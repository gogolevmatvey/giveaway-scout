import assert from 'node:assert/strict';
import { before, beforeEach, after, afterEach, test } from 'node:test';
import { remote } from 'webdriverio';
import { startFixtureServer } from './fixture-server.mjs';
import { registerFanaticalChecks } from './fanatical-ui.mjs';
import { historyViewport, scrollHistory, walkHistory, historyAnchor } from './history-ui.mjs';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';

// Real WebdriverIO/Chrome, but fake Tauri IPC. NOT a native acceptance suite.
// Deliberately not named *.test.*: Vitest must not collect node:test suites.
let server;
let browser;
const sourceIds = ['steamDb','freeSteamKeys','gamerPower','giveeClub','gamesForFarm','zeros','fanatical','epicGamesStore'];
async function selectSettingsSection(section) {
  const tab=browser.$(`[data-settings-section="${section}"]`);
  await tab.waitForEnabled();
  if(await tab.getAttribute('aria-selected')!=='true') await tab.click();
  await browser.waitUntil(async()=>await tab.getAttribute('aria-selected')==='true');
  await browser.$(`#settings-panel-${section}`).waitForDisplayed();
}
async function saveOrCloseSettings() {
  const save=browser.$('.settings-footer .dialog-actions .primary-button');
  if(await save.isEnabled()) await save.click();
  else {
    assert.equal(await browser.$('.settings-draft-status').getText(),'No changes');
    await browser.$('.settings-footer .dialog-actions .secondary-button').click();
  }
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
}
async function waitForSettingFocus(id) {
  await browser.waitUntil(async()=>await browser.execute(()=>document.activeElement?.id)===id,{timeoutMsg:'setting receives focus: '+id});
}
async function withForcedColors(check) {
  const debuggerAddress=browser.capabilities['goog:chromeOptions'].debuggerAddress;
  const targets=await(await fetch('http://'+debuggerAddress+'/json/list')).json();
  const currentUrl=await browser.getUrl(),target=targets.find(target=>target.type==='page'&&target.url===currentUrl);
  assert.ok(target,'the test owns the Chrome page used for forced-colors emulation');
  const devtools=new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve,reject)=>{devtools.addEventListener('open',resolve,{once:true});devtools.addEventListener('error',reject,{once:true});});
  let commandId=0;
  const emulate=features=>new Promise((resolve,reject)=>{
    const id=++commandId,receive=event=>{const message=JSON.parse(event.data);if(message.id!==id)return;devtools.removeEventListener('message',receive);if(message.error)reject(new Error(JSON.stringify(message.error)));else resolve();};
    devtools.addEventListener('message',receive);devtools.send(JSON.stringify({id,method:'Emulation.setEmulatedMedia',params:{features}}));
  });
  try {
    await emulate([{name:'forced-colors',value:'active'}]);
    await browser.waitUntil(async()=>await browser.execute(()=>matchMedia('(forced-colors: active)').matches));
    await check();
  } finally {
    await emulate([]);devtools.close();
    await browser.waitUntil(async()=>await browser.execute(()=>!matchMedia('(forced-colors: active)').matches));
  }
}
async function clickCardArea(selector, bottom = false) {
  const point = await browser.execute(({selector, bottom}) => {
    const rect = document.querySelector(selector).getBoundingClientRect();
    return {x: Math.round(rect.left + rect.width / 2), y: Math.round(bottom ? rect.bottom - 4 : rect.top + rect.height / 2)};
  }, {selector, bottom});
  await browser.performActions([{type:'pointer',id:'card-pointer',parameters:{pointerType:'mouse'},actions:[
    {type:'pointerMove',duration:0,origin:'viewport',...point},
    {type:'pointerDown',button:0},{type:'pointerUp',button:0},
  ]}]);
  await browser.releaseActions();
}
before(async () => {
  server = await startFixtureServer();
  browser = await remote({
    logLevel: 'error',
    connectionRetryCount: 0,
    connectionRetryTimeout: 60_000,
    waitforTimeout: 10_000,
    capabilities: {
      browserName: 'chrome',
      // These DOM checks need no BiDi websocket. Classic transport matches
      // the native suite and closes reliably after fixture navigations.
      'wdio:enforceWebDriverClassic': true,
      'goog:chromeOptions': {
        ...(process.env.WDIO_CHROME_BINARY ? {binary: process.env.WDIO_CHROME_BINARY} : {}),
        args: ['--headless=new', '--no-first-run', '--window-size=1100,900'],
      },
    },
  });
}, {timeout: 120_000});
beforeEach(async () => {
  await browser.url(server.url);
  await browser.$('.header-button').waitForEnabled();
});
afterEach(async () => {
  if (browser) {
    assert.deepEqual(await browser.execute(() => window.__uiTest.unexpected), []);
    assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='get_notification_history')),false,'the renderer never fetches the complete history');
  }
});
after(async () => {
  try { if (browser) await browser.deleteSession(); }
  finally { if (server) await server.close(); }
});

registerFanaticalChecks(() => browser);

const firstLaunchDialog = '[aria-labelledby="first-launch-title"]';
const firstLaunchMode = mode => browser.$('[data-first-launch-mode="' + mode + '"]');
const startupControl = name => browser.$('#first-launch-' + name);
const firstLaunchCountryOption = code => browser.$('#first-launch-country-list').$('[data-country="' + code + '"]');
const startupSettings = async () => browser.execute(() => {
  const {startAtLogin,autostartTarget,startInTray,keepRunningInTray,initialSyncMode,steamCountry,epicGamesCountry,epicGamesStoreEnabled}=window.__uiTest.settings;
  return {startAtLogin,autostartTarget,startInTray,keepRunningInTray,initialSyncMode,steamCountry,epicGamesCountry,epicGamesStoreEnabled};
});
const firstLaunchWrites = async () => browser.execute(() => window.__uiTest.calls
  .filter(call=>call.command==='update_settings')
  .map(({args:{settings:{startAtLogin,autostartTarget,startInTray,keepRunningInTray,initialSyncMode,steamCountry,epicGamesCountry,epicGamesStoreEnabled}}})=>
    ({startAtLogin,autostartTarget,startInTray,keepRunningInTray,initialSyncMode,steamCountry,epicGamesCountry,epicGamesStoreEnabled})));

async function firstLaunchCountryViewport() {
  return browser.execute(() => {
    const list = document.querySelector('#first-launch-country-list');
    const search = document.querySelector('#first-launch-country-search');
    const bounds = list.getBoundingClientRect();
    const top = bounds.top + list.clientTop;
    const bottom = top + list.clientHeight;
    const rows = [...list.querySelectorAll('[role="option"]')];
    const visibleRows = rows.filter(row => {
      const rect = row.getBoundingClientRect();
      return rect.bottom > top + 1 && rect.top < bottom - 1;
    });
    return {
      withinWindow: bounds.width > 0 && bounds.height > 0 && bounds.top >= 0 && bounds.bottom <= innerHeight + 1,
      scrollTop: list.scrollTop,
      visible: visibleRows.map(row => row.dataset.country),
      clipped: visibleRows.filter(row => {
        const rect = row.getBoundingClientRect();
        return rect.top < top - 1 || rect.bottom > bottom + 1;
      }).map(row => row.dataset.country),
      selected: rows.filter(row => row.getAttribute('aria-selected') === 'true').map(row => row.dataset.country),
      active: rows.filter(row => row.dataset.active === 'true').map(row => row.dataset.country),
      activeDescendant: search.getAttribute('aria-activedescendant'),
      outlined: visibleRows.filter(row => {
        const style = getComputedStyle(row);
        return style.outlineStyle !== 'none' && parseFloat(style.outlineWidth) >= 1;
      }).map(row => row.dataset.country),
      underlined: visibleRows.filter(row => getComputedStyle(row.querySelector('.first-launch-country-option-name')).textDecorationLine.includes('underline'))
        .map(row => row.dataset.country),
      fills: [...new Set(visibleRows.map(row => getComputedStyle(row).backgroundColor))],
      hovered: visibleRows.find(row => row.matches(':hover'))?.dataset.country ?? null,
      markerCount: list.querySelectorAll('svg').length,
    };
  });
}

test('first launch saves Windows and detected Epic defaults and starts a silent check with one choice',async()=>{
  await browser.url(server.url+'?firstLaunch=startup&epicRegion=DE');
  await browser.$(firstLaunchDialog).waitForDisplayed();
  assert.equal(await browser.$('#first-launch-title').getText(),'First setup');
  assert.equal(await startupControl('epic-enabled').isSelected(),true);
  assert.equal(await startupControl('epic-country').getAttribute('data-value'),'DE');
  assert.equal(await startupControl('steam-country').getAttribute('data-value'),'DE');
  assert.equal(await startupControl('start-at-login').isSelected(),true);
  assert.equal(await startupControl('window').isSelected(),true);
  assert.equal(await startupControl('close-hide').isSelected(),true);
  assert.equal((await startupSettings()).startAtLogin,false,'suggested login launch is still a draft');
  await browser.keys('Tab');
  await waitForSettingFocus('first-launch-start-at-login');
  await browser.keys('Tab');
  await waitForSettingFocus('first-launch-window');
  await browser.keys('ArrowDown');
  assert.equal(await startupControl('tray').isSelected(),true);
  await browser.keys('ArrowUp');
  assert.equal(await startupControl('window').isSelected(),true);
  await browser.keys('Tab');
  await waitForSettingFocus('first-launch-close-hide');
  await browser.keys('ArrowDown');
  assert.equal(await startupControl('close-exit').isSelected(),true);
  assert.equal(await startupControl('window').isSelected(),true);
  await browser.keys('ArrowUp');
  assert.equal(await startupControl('close-hide').isSelected(),true);
  assert.deepEqual(await firstLaunchWrites(),[]);
  await browser.execute(()=>document.querySelector('[data-first-launch-mode="silent"]').focus());
  await browser.keys('Enter');
  await browser.$(firstLaunchDialog).waitForExist({reverse:true});
  const expected={startAtLogin:true,autostartTarget:'gui',startInTray:false,keepRunningInTray:true,initialSyncMode:'silent',
    steamCountry:'DE',epicGamesCountry:'DE',epicGamesStoreEnabled:true};
  assert.deepEqual(await firstLaunchWrites(),[expected]);
  assert.deepEqual(await startupSettings(),expected);
  assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='check_now')),false,
    'saving the mode signals the Rust monitor without issuing a second IPC request');
});

test('first launch preserves the Windows and Epic drafts across a failed save',async()=>{
  await browser.url(server.url+'?firstLaunch=startup');
  await browser.$(firstLaunchDialog).waitForDisplayed();
  const country=startupControl('epic-country'),epic=startupControl('epic-enabled'),search=startupControl('country-search');
  await startupControl('tray').click();
  await startupControl('close-exit').click();
  await startupControl('start-at-login').click();
  assert.equal(await startupControl('window').isEnabled(),false);
  assert.equal(await startupControl('tray').isEnabled(),false);
  assert.equal(await startupControl('tray').isSelected(),true,'turning off startup retains the chosen mode in the draft');
  assert.deepEqual(await firstLaunchWrites(),[]);
  await startupControl('start-at-login').click();
  assert.equal(await startupControl('tray').isEnabled(),true);
  assert.equal(await startupControl('tray').isSelected(),true);
  const steam=startupControl('steam-country');
  await steam.click();
  await waitForSettingFocus('first-launch-country-search');
  assert.equal(await startupControl('title').getText(),'Steam store country');
  await search.setValue('ru');
  await firstLaunchCountryOption('RU').click();
  await waitForSettingFocus('first-launch-steam-country');
  assert.equal(await steam.getAttribute('data-value'),'RU');
  assert.equal(await epic.isSelected(),false);
  await epic.click();
  await waitForSettingFocus('first-launch-country-search');
  await search.setValue('jp');
  await firstLaunchCountryOption('JP').waitForDisplayed();
  assert.equal(await firstLaunchCountryOption('US').isExisting(),false);
  assert.equal(await search.getAttribute('aria-activedescendant'),'first-launch-country-option-JP');
  await browser.keys('Enter');
  await waitForSettingFocus('first-launch-epic-enabled');
  assert.equal(await epic.isSelected(),true);
  assert.equal(await country.getAttribute('data-value'),'JP');
  assert.deepEqual(await firstLaunchWrites(),[]);
  assert.equal((await startupSettings()).epicGamesCountry,null);
  await browser.execute(()=>{window.__uiTest.failSettingsWrites=1;window.__uiTest.pauseSettingsWrite=true;});
  await firstLaunchMode('notifyCurrent').click();
  await browser.waitUntil(async()=>!(await firstLaunchMode('silent').isEnabled())&&!(await firstLaunchMode('notifyCurrent').isEnabled()));
  assert.equal(await country.isEnabled(),false);
  await browser.waitUntil(()=>browser.execute(()=>typeof window.__uiTest.finishSettingsWrite==='function'));
  await browser.keys('Enter');
  const alternative={startAtLogin:true,autostartTarget:'gui',startInTray:true,keepRunningInTray:false,
    initialSyncMode:'notifyCurrent',steamCountry:'RU',epicGamesCountry:'JP',epicGamesStoreEnabled:true};
  assert.deepEqual(await firstLaunchWrites(),[alternative],'a pending save disables both choices');
  await browser.execute(()=>{window.__uiTest.pauseSettingsWrite=false;window.__uiTest.finishSettingsWrite();});
  await browser.$(firstLaunchDialog).$('[role="alert"]').waitForDisplayed();
  assert.equal(await startupControl('tray').isSelected(),true);
  assert.equal(await startupControl('close-exit').isSelected(),true);
  assert.equal(await epic.isSelected(),true);
  assert.equal(await country.getAttribute('data-value'),'JP');
  assert.equal(await steam.getAttribute('data-value'),'RU');
  assert.equal((await startupSettings()).steamCountry,null);
  assert.equal((await startupSettings()).initialSyncMode,null);
  assert.equal((await startupSettings()).startAtLogin,false);
  assert.equal((await startupSettings()).epicGamesCountry,null);
  await firstLaunchMode('notifyCurrent').click();
  await browser.$(firstLaunchDialog).waitForExist({reverse:true});
  assert.deepEqual(await firstLaunchWrites(),[alternative,alternative]);
  assert.deepEqual(await startupSettings(),alternative);
});

test('first launch lets users skip Epic without a region and cancel country selection',async()=>{
  await browser.url(server.url+'?firstLaunch=startup');
  const dialog=browser.$(firstLaunchDialog),epic=startupControl('epic-enabled'),country=startupControl('epic-country');
  await dialog.waitForDisplayed();
  assert.equal(await epic.isSelected(),false);
  assert.equal(await epic.getAttribute('data-country'),'');
  assert.equal(await country.isExisting(),false);
  assert.equal(await startupControl('epic-country-hint').getText(),'Source is off.');
  assert.equal((await startupSettings()).epicGamesCountry,null);
  await epic.click();
  await waitForSettingFocus('first-launch-country-search');
  assert.equal(await dialog.getAttribute('data-first-launch-view'),'country');
  await startupControl('country-search').setValue('Japan');
  await firstLaunchCountryOption('JP').waitForDisplayed();
  await startupControl('country-back').click();
  await waitForSettingFocus('first-launch-epic-enabled');
  assert.equal(await epic.isSelected(),false);
  await browser.keys('Space');
  await waitForSettingFocus('first-launch-country-search');
  await browser.keys('Escape');
  await waitForSettingFocus('first-launch-epic-enabled');
  assert.equal(await dialog.isDisplayed(),true);
  assert.equal(await epic.isSelected(),false);
  assert.equal(await epic.getAttribute('data-country'),'');
  assert.equal(await country.isExisting(),false);
  assert.deepEqual(await firstLaunchWrites(),[]);
  await startupControl('start-at-login').click();
  assert.equal(await startupControl('close-hide').isEnabled(),true);
  await firstLaunchMode('silent').click();
  await dialog.waitForExist({reverse:true});
  assert.deepEqual(await firstLaunchWrites(),[
    {startAtLogin:false,autostartTarget:'gui',startInTray:false,keepRunningInTray:true,initialSyncMode:'silent',
      steamCountry:null,epicGamesCountry:null,epicGamesStoreEnabled:false},
  ]);
});

test('first launch can skip Epic while retaining the detected country',async()=>{
  await browser.url(server.url+'?firstLaunch=startup&epicRegion=DE');
  const dialog=browser.$(firstLaunchDialog),epic=startupControl('epic-enabled'),country=startupControl('epic-country');
  await dialog.waitForDisplayed();
  await browser.execute(()=>document.querySelector('#first-launch-epic-country').focus());
  await browser.keys('Enter');
  await waitForSettingFocus('first-launch-country-search');
  await browser.keys('Escape');
  await waitForSettingFocus('first-launch-epic-country');
  assert.equal(await dialog.isDisplayed(),true);
  assert.equal(await country.getAttribute('data-value'),'DE');
  await epic.click();
  assert.equal(await epic.isSelected(),false);
  assert.equal(await country.isExisting(),false);
  assert.equal(await epic.getAttribute('data-country'),'DE');
  assert.equal(await startupControl('epic-country-hint').getText(),'Source is off.');
  await epic.click();
  assert.equal(await epic.isSelected(),true);
  assert.equal(await country.isEnabled(),true);
  assert.equal(await dialog.getAttribute('data-first-launch-view'),'setup');
  await epic.click();
  assert.deepEqual(await firstLaunchWrites(),[]);
  assert.equal((await startupSettings()).epicGamesStoreEnabled,true,'skipping Epic remains a draft until the first check');
  await firstLaunchMode('silent').click();
  await dialog.waitForExist({reverse:true});
  const [saved]=await firstLaunchWrites();
  assert.equal(saved.epicGamesCountry,'DE');
  assert.equal(saved.epicGamesStoreEnabled,false);
});

test('an unfinished existing profile only chooses the first check mode and keeps startup settings',async()=>{
  await browser.url(server.url+'?firstLaunch=legacy');
  await browser.$(firstLaunchDialog).waitForDisplayed();
  assert.equal(await startupControl('start-at-login').isExisting(),false);
  assert.equal(await startupControl('epic-country').isExisting(),false);
  assert.equal(await startupControl('steam-country').isExisting(),false);
  assert.equal(await startupControl('epic-enabled').isExisting(),false);
  assert.equal(await firstLaunchMode('silent').isDisplayed(),true);
  const previous=await startupSettings();
  await firstLaunchMode('notifyCurrent').click();
  await browser.$(firstLaunchDialog).waitForExist({reverse:true});
  assert.deepEqual(await firstLaunchWrites(),[{...previous,initialSyncMode:'notifyCurrent'}]);
});

test('first-launch controls are reachable on narrow and standard windows in English and Russian',async()=>{
  const report=process.env.GIVEAWAY_SCOUT_BROWSER_REPORT;
  if(report) await mkdir(report,{recursive:true});
  const original=await browser.getWindowSize();
  const actionLabels = {
    en: {heading:'Notifications',silent:'New giveaways only',notifyCurrent:'Current and new giveaways'},
    ru: {heading:'Уведомления',silent:'Только о новых раздачах',notifyCurrent:'О текущих и новых раздачах'},
  };
  try {
    for(const language of ['en','ru']) {
      await browser.url(server.url+'?firstLaunch=startup&epicRegion=DE&language='+language);
      await browser.$(firstLaunchDialog).waitForDisplayed();
      await browser.waitUntil(()=>browser.execute(expected=>document.documentElement.lang===expected,language));
      assert.equal(await browser.$('#first-launch-title').getText(),language==='ru'?'Первая настройка':'First setup');
      assert.equal(await startupControl('notifications-title').getText(),actionLabels[language].heading);
      for(const width of [760,960]) {
        const height=600;
        await browser.waitUntil(async()=>{
          const viewport=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
          if(viewport.width===width&&viewport.height===height) return true;
          const outer=await browser.getWindowSize();
          await browser.setWindowSize(outer.width+width-viewport.width,outer.height+height-viewport.height);
          return false;
        },{timeoutMsg:'first-launch viewport reaches '+width+'x'+height});
        for(const mode of ['silent','notifyCurrent']) {
          await firstLaunchMode(mode).scrollIntoView({block:'nearest'});
          assert.equal(await firstLaunchMode(mode).isClickable(),true);
          assert.equal(await startupControl(`${mode}-name`).getText(),actionLabels[language][mode]);
        }
        assert.equal(await browser.execute(()=>document.documentElement.scrollWidth>innerWidth),false);
        if(report) {
          await browser.execute(()=>{document.querySelector('.first-launch-dialog').scrollTop=0;});
          await browser.saveScreenshot(path.join(report,'first-launch-'+language+'-'+width+'x'+height+'.png'));
        }
        await startupControl('epic-country').scrollIntoView({block:'nearest'});
        await startupControl('epic-country').click();
        const dialog=browser.$(firstLaunchDialog),search=startupControl('country-search');
        await waitForSettingFocus('first-launch-country-search');
        assert.equal(await dialog.getAttribute('data-first-launch-view'),'country');
        assert.equal(await firstLaunchMode('silent').isExisting(),false);
        const initial = await firstLaunchCountryViewport();
        assert.ok(initial.withinWindow);
        assert.ok(initial.visible.length > 1 && initial.visible.length <= 9);
        assert.ok(initial.visible.includes('DE'));
        assert.deepEqual(initial.clipped, []);
        assert.deepEqual(initial.selected, ['DE']);
        assert.deepEqual(initial.active, []);
        assert.equal(initial.activeDescendant, null);
        assert.deepEqual(initial.outlined, []);
        assert.equal(initial.markerCount, 0);
        if(report) await browser.saveScreenshot(path.join(report,'first-launch-epic-country-'+language+'-'+width+'x'+height+'.png'));
        await firstLaunchCountryOption('DE').moveTo();
        const hovered = await firstLaunchCountryViewport();
        assert.equal(hovered.hovered, 'DE');
        assert.deepEqual(hovered.active, []);
        assert.equal(hovered.activeDescendant, null);
        assert.deepEqual(hovered.underlined, []);
        assert.deepEqual(hovered.outlined, []);
        assert.deepEqual(hovered.fills, initial.fills);
        await browser.keys('ArrowDown');
        const started = await firstLaunchCountryViewport();
        assert.deepEqual(started.active, ['DE']);
        assert.equal(started.activeDescendant, 'first-launch-country-option-DE');
        assert.deepEqual(started.outlined, ['DE']);
        assert.deepEqual(started.fills, initial.fills);
        if(report) await browser.saveScreenshot(path.join(report,'first-launch-epic-country-keyboard-'+language+'-'+width+'x'+height+'.png'));
        await browser.keys('ArrowDown');
        const moved = await firstLaunchCountryViewport();
        assert.equal(moved.active.length, 1);
        assert.notEqual(moved.active[0], 'DE');
        assert.equal(moved.activeDescendant, `first-launch-country-option-${moved.active[0]}`);
        assert.ok(moved.visible.includes(moved.active[0]));
        assert.deepEqual(moved.selected, ['DE']);
        assert.deepEqual(moved.outlined, moved.active);
        assert.deepEqual(moved.fills, initial.fills);
        for(let step=0;step<9;step++) await browser.keys('ArrowDown');
        const scrolled = await firstLaunchCountryViewport();
        assert.ok(scrolled.scrollTop > initial.scrollTop);
        assert.deepEqual(scrolled.clipped, []);
        assert.ok(scrolled.visible.includes(scrolled.active[0]));
        const countryName=language==='ru'?'Япония':'Japan';
        const checkSearch = async () => {
          await search.setValue(countryName.toLowerCase());
          const japan = firstLaunchCountryOption('JP');
          await japan.waitForDisplayed();
          assert.match(await japan.getText(),new RegExp(countryName));
          const filtered = await firstLaunchCountryViewport();
          assert.deepEqual(filtered.active, ['JP']);
          assert.equal(filtered.activeDescendant, 'first-launch-country-option-JP');
          assert.deepEqual(filtered.outlined, ['JP']);
          assert.deepEqual(filtered.selected, []);
        };
        if(language==='en' && width===960) {
          await withForcedColors(async () => {
            assert.deepEqual((await firstLaunchCountryViewport()).outlined, scrolled.active);
            await checkSearch();
          });
        } else await checkSearch();
        await browser.keys('Escape');
        await waitForSettingFocus('first-launch-epic-country');
        assert.equal(await startupControl('epic-country').getAttribute('data-value'),'DE');
        const epicCardHeight = () => browser.execute(() => document.querySelector('.first-launch-epic').getBoundingClientRect().height);
        const enabledHeight = await epicCardHeight();
        const epic = startupControl('epic-enabled');
        await epic.click();
        assert.equal(await startupControl('epic-country').isExisting(),false);
        assert.equal(await epic.getAttribute('data-country'),'DE');
        assert.equal(await startupControl('epic-country-hint').getText(),language==='ru'?'Источник выключен.':'Source is off.');
        assert.ok(Math.abs((await epicCardHeight()) - enabledHeight) <= 1);
        if(report) await browser.saveScreenshot(path.join(report,'first-launch-epic-off-'+language+'-'+width+'x'+height+'.png'));
        await epic.click();
        assert.equal(await startupControl('epic-country').getAttribute('data-value'),'DE');
      }
      assert.deepEqual(await firstLaunchWrites(),[]);
    }
  } finally {await browser.setWindowSize(original.width,original.height);}
},{timeout:90_000});

test('GUI-only startup keeps a removed console preference until explicitly enabled',async()=>{
  await browser.url(server.url+'?removedCli');
  await browser.$('.header-button').waitForEnabled();
  const original=await startupSettings();
  assert.equal(original.autostartTarget,'cli');
  const openApplication=async language=>{
    await browser.$('.header-button').click();
    await selectSettingsSection('application');
    assert.equal(await browser.$('#autostart-target, #autostart-target-hint').isExisting(),false);
    assert.deepEqual(await browser.execute(()=>Array.from(
      document.querySelectorAll('#settings-panel-application .segmented-control button'),button=>button.lang)),['en','ru']);
    assert.equal(await browser.$('#settings-panel-application button[lang="'+language+'"]').getAttribute('aria-pressed'),'true');
    assert.equal(await browser.$('#start-at-login').isSelected(),false);
    assert.equal(await browser.$('#start-at-login').isEnabled(),true);
    assert.equal(await browser.$('#start-in-tray').isEnabled(),false);
  };
  await openApplication('en');
  await browser.$('#settings-panel-application button[lang="ru"]').click();
  await saveOrCloseSettings();
  assert.deepEqual(await startupSettings(),original);
  await openApplication('ru');
  await browser.$('#start-at-login').scrollIntoView({block:'center'});
  await browser.$('#start-at-login').click();
  assert.equal(await browser.$('#start-in-tray').isEnabled(),true);
  await browser.$('#start-in-tray').click();
  await saveOrCloseSettings();
  assert.deepEqual(await startupSettings(),{...original,startAtLogin:true,autostartTarget:'gui',startInTray:true});
});

test('autostart select supports keyboard and Escape before closing settings',async()=>{
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  const target=browser.$('#autostart-target');
  await target.scrollIntoView({block:'center'});
  await target.click();
  assert.equal(await target.getAttribute('aria-expanded'),'true');
  assert.equal(await browser.$$('[role="listbox"]').length,1);
  await browser.keys('End');
  await browser.keys('Escape');
  assert.equal(await target.getAttribute('data-value'),'gui');
  await target.click();
  await browser.keys('Home');
  await browser.keys('ArrowDown');
  await browser.keys('Enter');
  assert.equal(await target.getAttribute('data-value'),'cli');
  await target.click();
  await browser.keys('d');
  await browser.keys('Enter');
  assert.equal(await target.getAttribute('data-value'),'gui');
  await target.click();
  await browser.keys('Tab');
  assert.equal(await browser.$('[role="listbox"]').isExisting(),false);
  await target.click();
  assert.equal(await browser.$('[role="listbox"]').isDisplayed(),true);
  await browser.keys('Escape');
  assert.equal(await browser.$('[role="listbox"]').isExisting(),false);
  assert.equal(await browser.$('[role="dialog"]').isExisting(),true);
  await browser.keys('Escape');
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.url(server.url+'?dev');
  await browser.$('.header-button').waitForEnabled();
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  assert.equal(await browser.$('#autostart-target').isEnabled(),false);
});

test('settings controls keep text styles while rounded checkboxes and full-width options expose every state',async()=>{
  await browser.$('.header-button').click();
  const checkbox=browser.$('#source-enabled-freeSteamKeys');
  const checkboxStyle=()=>browser.execute(()=>{
    const input=document.querySelector('#source-enabled-freeSteamKeys'),style=getComputedStyle(input);
    return {appearance:style.appearance,radius:parseFloat(style.borderRadius),width:input.getBoundingClientRect().width,
      background:style.backgroundColor,outline:parseFloat(style.outlineWidth),focus:input.matches(':focus-visible')};
  });
  const checked=await checkboxStyle();
  assert.equal(checked.appearance,'none');assert.ok(checked.radius>=3&&checked.radius<=checked.width/2);
  await browser.$('label[for="source-enabled-freeSteamKeys"] > span').click();
  assert.equal(await checkbox.isSelected(),false,'clicking the label toggles the native input');
  assert.notEqual((await checkboxStyle()).background,checked.background);
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),true);
  assert.equal(await browser.execute(()=>getComputedStyle(document.querySelector('.dialog-actions .primary-button')).color),'rgb(255, 255, 255)');
  await browser.keys('Tab');await browser.keys(['Shift','Tab']);
  assert.equal(await checkbox.isFocused(),true);
  const focused=await checkboxStyle();assert.equal(focused.focus,true);assert.ok(focused.outline>=2);
  await browser.keys(' ');
  assert.equal(await checkbox.isSelected(),true,'Space changes the focused checkbox');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false,'restoring the checkbox restores a clean draft');
  const text=await browser.execute(()=>{
    const read=selector=>{const style=getComputedStyle(document.querySelector(selector));return {size:style.fontSize,color:style.color};};
    return {label:read('label[for="source-enabled-freeSteamKeys"] > span'),hint:read('#source-interval-range'),
      active:read('#settings-tab-sources'),inactive:read('#settings-tab-notifications'),status:read('.settings-draft-status'),
      save:read('.settings-footer .dialog-actions .primary-button'),cancel:read('.settings-footer .dialog-actions .secondary-button')};
  });
  assert.deepEqual(text,{
    label:{size:'12px',color:'rgb(216, 222, 235)'},hint:{size:'12px',color:'rgb(163, 172, 190)'},
    active:{size:'12px',color:'rgb(237, 241, 250)'},inactive:{size:'12px',color:'rgb(178, 187, 205)'},
    status:{size:'12px',color:'rgb(232, 236, 246)'},save:{size:'12px',color:'rgb(150, 162, 186)'},cancel:{size:'12px',color:'rgb(199, 208, 255)'},
  },'the typography proposal was cancelled; labels, help, navigation and button text stay unchanged');
  await withForcedColors(async () => {
    assert.equal((await checkboxStyle()).appearance,'auto','forced colors use the native accessible checkbox');
    await browser.keys(' ');assert.equal(await checkbox.isSelected(),false);
    await browser.keys(' ');assert.equal(await checkbox.isSelected(),true,'native forced-colors fallback still supports Space');
  });
  await selectSettingsSection('application');
  const disabled=browser.$('#start-in-tray'),before=await disabled.isSelected();
  assert.equal(await disabled.isEnabled(),false);
  await browser.$('label:has(#start-in-tray) strong').click();
  assert.equal(await disabled.isSelected(),before,'a disabled rounded checkbox ignores label activation');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
  const trigger=browser.$('#autostart-target');await trigger.scrollIntoView({block:'center'});await trigger.click();
  const other=browser.$('[role="option"][data-value="cli"]');
  const popupStyle=()=>browser.execute(()=>{
    const popup=document.querySelector('[role="listbox"]'),panel=popup.getBoundingClientRect(),style=getComputedStyle(popup);
    const options=[...popup.querySelectorAll('[role="option"]')].map(option=>{
      const rect=option.getBoundingClientRect(),css=getComputedStyle(option);
      return {id:option.id,left:rect.left,right:rect.right,top:rect.top,bottom:rect.bottom,selected:option.getAttribute('aria-selected')==='true',
        active:option.dataset.active,hovered:option.dataset.hovered,background:css.backgroundColor,shadow:css.boxShadow,color:css.color,size:css.fontSize};
    });
    return {innerLeft:panel.left+parseFloat(style.borderLeftWidth)+parseFloat(style.paddingLeft),
      innerRight:panel.right-parseFloat(style.borderRightWidth)-parseFloat(style.paddingRight),scrolls:popup.scrollHeight>popup.clientHeight,
      font:style.fontSize,color:style.color,options};
  });
  const initial=await popupStyle();assert.equal(initial.scrolls,false);assert.equal(initial.font,'12px');assert.equal(initial.color,'rgb(237, 241, 248)');
  for(const option of initial.options) {
    assert.ok(Math.abs(option.left-initial.innerLeft)<=1&&Math.abs(option.right-initial.innerRight)<=1,JSON.stringify(initial));
    assert.equal(option.size,'12px');
  }
  assert.ok(initial.options[1].top-initial.options[0].bottom>=2,'option highlights have a visible gap');
  const normal=initial.options.find(option=>!option.selected);assert.equal(normal.color,'rgb(237, 241, 248)');
  await other.moveTo();
  await browser.waitUntil(async()=>await other.getAttribute('data-hovered')==='true');
  const hovered=await popupStyle(),selected=hovered.options.find(option=>option.selected),active=hovered.options.find(option=>!option.selected);
  assert.equal(selected.background,'rgb(40, 52, 85)');assert.equal(selected.color,'rgb(214, 222, 255)');
  assert.notEqual(active.background,selected.background);assert.notEqual(active.background,normal.background);assert.notEqual(active.shadow,'none');
  assert.equal(active.color,'rgb(243, 245, 255)');
  await browser.$('.dialog-header h2').moveTo();
  await browser.waitUntil(async()=>await other.getAttribute('data-hovered')==='false');
  const left=(await popupStyle()).options.find(option=>!option.selected);
  assert.equal(left.background,normal.background,'leaving the popup removes pointer highlighting');assert.equal(left.color,normal.color);
  await browser.keys('Home');await browser.keys('ArrowDown');
  assert.equal(await trigger.getAttribute('aria-activedescendant'),await other.getAttribute('id'));
  assert.equal(await other.getAttribute('data-active'),'true');
  await browser.keys('Escape');assert.equal(await browser.$('[role="listbox"]').isExisting(),false);
  assert.equal(await browser.$('[role="dialog"]').isDisplayed(),true);
  if(process.env.GIVEAWAY_SCOUT_BROWSER_REPORT) {
    const directory=process.env.GIVEAWAY_SCOUT_BROWSER_REPORT;await mkdir(directory,{recursive:true});
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight),measurements=[];
    try {
      for(const language of ['en','ru']) {
        if(language==='ru') {
          await browser.$('button=Русский').click();await browser.$('.dialog-actions .primary-button').click();
          await browser.$('[role="dialog"]').waitForExist({reverse:true});await browser.$('.header-button').click();await selectSettingsSection('application');
        }
        for(const [width,height] of [[1100,740],[760,600]]) {
          await browser.setWindowSize(width,height+chromeHeight);
          // Chrome can change its outer/client decoration offset on the first
          // resize. Correct against the actual client bounds before exporting.
          for(let attempt=0;attempt<3;attempt++) {
            const client=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
            if(client.width===width&&client.height===height)break;
            const outer=await browser.getWindowSize();
            await browser.setWindowSize(outer.width+width-client.width,outer.height+height-client.height);
          }
          const client=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
          assert.deepEqual(client,{width,height},'exported popup uses the exact requested client size');
          const popupTrigger=browser.$('#autostart-target'),popupOther=browser.$('[role="option"][data-value="cli"]');
          await popupTrigger.scrollIntoView({block:'center'});await popupTrigger.click();await popupOther.moveTo();
          await browser.waitUntil(async()=>await popupOther.getAttribute('data-hovered')==='true');
          measurements.push({language,width,height,popup:await popupStyle()});
          await browser.saveScreenshot(path.join(directory,language+'-'+width+'x'+height+'-application-popup.png'));
          await browser.keys('Escape');await browser.$('[role="listbox"]').waitForExist({reverse:true});
        }
      }
      await writeFile(path.join(directory,'geometry.json'),JSON.stringify({kind:'real Chrome renderer; fake Tauri release-mode IPC, isDevelopment:false; native e2e build separately verifies its disabled autostart controls',measurements},null,2)+'\n');
    } finally {await browser.setWindowSize(1100,900);}
  }
  await browser.keys('Escape');
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
});

test('application select opens above a low anchor, repositions on resize and supports Russian prefix search',async()=>{
  try {
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
    await browser.setWindowSize(760,600+chromeHeight);
    await browser.$('.header-button').click();await selectSettingsSection('application');await browser.$('button=Русский').click();
    await browser.$('.dialog-actions .primary-button').click();
    await browser.$('[role="dialog"]').waitForExist({reverse:true});
    await browser.$('.header-button').click();
    await selectSettingsSection('application');
    const field=browser.$('#autostart-target');
    // The remaining select has just two choices. Taller options give the real
    // portal insufficient room below its genuine anchor in the settings pane.
    await browser.execute(()=>{
      const style=document.createElement('style');
      style.textContent='.app-select-popup .app-select-option { min-height: 128px; }';
      document.head.append(style);
      // Extra preceding content models longer labels and makes the real
      // scroll pane place the trigger near its lower edge. No DOM reparenting.
      document.querySelector('#autostart-target').closest('.input-setting').style.marginTop='180px';
    });
    await field.scrollIntoView({block:'end'});
    await field.click();
    await browser.waitUntil(async()=>await browser.$('[role="listbox"]').getAttribute('data-placement')==='above');
    await browser.setWindowSize(820,620+chromeHeight);
    await field.scrollIntoView({block:'end'});
    if(await field.getAttribute('aria-expanded')!=='true') await field.click();
    await browser.waitUntil(async()=>await browser.execute(()=>{
      const panel=document.querySelector('[role="listbox"]')?.getBoundingClientRect();
      return panel&&panel.top>=0&&panel.bottom<=innerHeight&&panel.right<=innerWidth;
    }));
    const geometry=await browser.execute(()=>{
      const listbox=document.querySelector('[role="listbox"]'),panel=listbox.getBoundingClientRect(),anchor=document.querySelector('#autostart-target').getBoundingClientRect();
      return {top:panel.top,bottom:panel.bottom,anchorTop:anchor.top,anchorBottom:anchor.bottom,right:panel.right,width:innerWidth,placement:listbox.dataset.placement};
    });
    assert.ok(geometry.top>=0&&geometry.right<=geometry.width,JSON.stringify(geometry));
    if(geometry.placement==='above') assert.ok(geometry.bottom<=geometry.anchorTop,JSON.stringify(geometry));
    else {assert.equal(geometry.placement,'below');assert.ok(geometry.top>=geometry.anchorBottom,JSON.stringify(geometry));}
    await browser.keys('м');await browser.keys('о');await browser.keys('н');await browser.keys('Enter');
    assert.equal(await field.getAttribute('data-value'),'cli');
    await field.click();
    await selectSettingsSection('sources');
    await browser.$('[role="listbox"]').waitForExist({reverse:true});
  } finally {await browser.setWindowSize(1100,900);}
});

test('source details show one localized error without raw diagnostics and clear after recovery',async()=>{
  const diagnostic='https://give.gamesforfarm.com/: connection reset by peer (os error 10054)\n<script>window.__diagnosticExecuted=true</script>';
  const fail=reason=>browser.execute(({message,reason})=>{
      const failure={source:'gamesForFarm',message,reason};
      const state=window.__uiTest.monitor.sourceStates.find(state=>state.source==='gamesForFarm');
      Object.assign(state,{phase:'error',lastError:failure});
      window.__uiTest.emit('monitor-changed');
    },{message:diagnostic,reason});
  await fail({code:'connection'});
  const details=browser.$('[data-source="gamesForFarm"] .source-details');
  const summary=details.$('summary');
  const summaryState=()=>browser.execute(()=>{
    const element=document.querySelector('[data-source="gamesForFarm"] .source-details summary');
    const style=getComputedStyle(element);
    return {open:element.parentElement.open,focused:document.activeElement===element,
      focusVisible:element.matches(':focus-visible'),outline:style.outlineStyle,width:style.outlineWidth,
      offset:style.outlineOffset,color:style.outlineColor,radius:style.borderRadius};
  });
  await summary.waitForDisplayed();
  await summary.click();
  const pointer=await summaryState();
  assert.equal(pointer.open,true,'click opens the native details element');
  assert.equal(pointer.focused,true);
  assert.equal(pointer.focusVisible,false);
  assert.equal(pointer.outline,'none');
  await browser.execute(()=>document.querySelector('[data-source="gamesForFarm"] .source-row').focus());
  await browser.keys('Tab');
  const keyboard=await summaryState();
  assert.deepEqual(keyboard,{open:true,focused:true,focusVisible:true,outline:'solid',width:'2px',offset:'2px',
    color:'rgb(120, 137, 219)',radius:'4px'});
  await browser.keys('Enter');
  await browser.waitUntil(async()=>!(await summaryState()).open);
  await browser.keys(' ');
  await browser.waitUntil(async()=>(await summaryState()).open);
  await withForcedColors(async()=>{
    const highlight=await browser.execute(()=>{
      const sample=document.createElement('span');
      sample.style.cssText='outline: 2px solid Highlight; forced-color-adjust: none';
      document.body.append(sample);
      const color=getComputedStyle(sample).outlineColor;
      sample.remove();
      return color;
    });
    assert.deepEqual(await summaryState(),{...keyboard,color:highlight},'keyboard focus keeps the system high-contrast color');
  });
  const cases=[
    {reason:{code:'connection'},en:'Connection to the source failed.',ru:'Ошибка соединения с источником.'},
    {reason:{code:'invalidFeed'},en:'The giveaway list could not be recognized.',ru:'Не удалось распознать список раздач.'},
    {reason:{code:'http',status:503},en:'The website returned HTTP 503.',ru:'Сайт вернул ошибку HTTP 503.'},
    {reason:{code:'futureError'},en:'The source could not be checked.',ru:'Не удалось проверить источник.'},
    {reason:{code:'http',status:700},en:'The source could not be checked.',ru:'Не удалось проверить источник.'},
  ];
  for(const language of ['en','ru']) {
    if(language==='ru') {
      await browser.$('.header-button').click();await selectSettingsSection('application');
      await browser.$('button=Русский').click();await browser.$('.dialog-actions .primary-button').click();
      await browser.$('[role="dialog"]').waitForExist({reverse:true});
    }
    for(const example of cases) {
      await fail(example.reason);
      await browser.waitUntil(async()=>await details.$('.setting-error').getText()===example[language]);
      assert.equal(await details.$$('p').length,1,'one user-facing error paragraph');
      assert.equal((await details.getText()).includes('Games for Farm:'),false,'source name is already in the row heading');
      assert.equal(await details.$('.source-diagnostic').isExisting(),false);
      assert.equal(await browser.execute(()=>document.body.textContent.includes('connection reset by peer')),false);
      assert.equal(await details.$('script').isExisting(),false);
      assert.equal(await browser.execute(()=>window.__diagnosticExecuted===true),false);
      assert.equal(await browser.execute(()=>window.__uiTest.monitor.sourceStates.find(state=>state.source==='gamesForFarm').lastError.message),diagnostic,'raw diagnostic remains unchanged in the API model');
    }
  }
  await browser.execute(()=>{
    Object.assign(window.__uiTest.monitor.sourceStates.find(state=>state.source==='gamesForFarm'),{phase:'ok',lastError:null});
    window.__uiTest.emit('monitor-changed');
  });
  await details.waitForExist({reverse:true});
});

test('polished layout uses matching scrollbars, separates source actions and balances history cards',async()=>{
  try {
    await browser.url(server.url+'?history&merged&update');
    await browser.$('.history-item:first-child').waitForDisplayed();
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
    for(const [width,height] of [[1100,740],[760,600]]) {
      await browser.setWindowSize(width,height+chromeHeight);
      // Resize can place the previous pointer over a thumb. Compare scrollbar
      // colors with both scrollbars at rest before testing the row hover below.
      await browser.$('.header-button').moveTo();
      const layout=await browser.execute(()=>{
        const list=document.querySelector('.source-list'), history=document.querySelector('.history-list');
        const actions=document.querySelector('.source-actions');
        const row=document.querySelector('.history-item-layout'),main=row.querySelector('.history-open'),side=row.querySelector('.history-item-actions');
        const rect=element=>{const r=element.getBoundingClientRect();return {top:r.top,bottom:r.bottom,left:r.left,right:r.right};};
        const scroll=element=>({thumb:getComputedStyle(element,'::-webkit-scrollbar-thumb').backgroundColor,width:getComputedStyle(element,'::-webkit-scrollbar').width,arrows:getComputedStyle(element,'::-webkit-scrollbar-button').display});
        const font=selector=>parseFloat(getComputedStyle(document.querySelector(selector)).fontSize);
        const sourceWidth=document.querySelector('.sources-card').getBoundingClientRect().width,historyWidth=document.querySelector('.history-card').getBoundingClientRect().width;
        return {width:innerWidth,height:innerHeight,gap:rect(actions).top-rect(list).bottom,sourceScroll:scroll(list),historyScroll:scroll(history),main:rect(main),side:rect(side),row:rect(row),sourceShare:sourceWidth/(sourceWidth+historyWidth),
          sourceListBorders:['Top','Right','Bottom','Left'].map(side=>parseFloat(getComputedStyle(list)['border'+side+'Width'])),
          fonts:{sourceTitle:font('.source-row strong'),sourceMetadata:font('.source-row div > span'),sourceStatus:font('.source-phase'),historyTitle:font('.history-item strong'),historyMetadata:font('.history-item small'),historyDate:font('.history-item time')},
          mainTestButton:document.querySelector('.sources-card .test-notification-button')!==null,overflow:document.documentElement.scrollWidth>innerWidth};
      });
      assert.ok(layout.gap>=12,JSON.stringify(layout));
      assert.deepEqual(layout.sourceScroll,layout.historyScroll);
      assert.equal(layout.sourceScroll.arrows,'none');
      assert.equal(layout.overflow,false);
      assert.equal(layout.mainTestButton,false);
      assert.ok(layout.sourceListBorders.every(width=>width===0),JSON.stringify(layout));
      for(const [name,font] of Object.entries(layout.fonts)) assert.ok(font>=(name.endsWith('Title')?14:12),`${name}: ${font}px`);
      assert.ok(layout.side.right<=layout.row.right+1,JSON.stringify(layout));
      if(width===1100) {
        assert.ok(layout.sourceShare>=0.28&&layout.sourceShare<=0.35,JSON.stringify(layout));
        assert.ok(layout.side.left>=layout.main.right-1,JSON.stringify(layout));
      }
      const source=browser.$('[data-source="giveeClub"] .source-row');
      await browser.$('.header-button').moveTo();
      const resting=await source.getCSSProperty('background-color');
      await source.moveTo();
      await browser.waitUntil(async()=>(await source.getCSSProperty('background-color')).value!==resting.value);
      const sourceEdge=await browser.execute(()=>{
        const list=document.querySelector('.source-list'),row=document.querySelector('[data-source="giveeClub"] .source-row');
        const bounds=list.getBoundingClientRect(),entry=row.getBoundingClientRect();
        return {scrolling:list.scrollHeight>list.clientHeight,rightGap:bounds.right-parseFloat(getComputedStyle(list).borderRightWidth)-entry.right,
          rightPixelIsRow:row.contains(document.elementFromPoint(entry.right-2,entry.top+entry.height/2))};
      });
      if(!sourceEdge.scrolling) assert.ok(Math.abs(sourceEdge.rightGap)<=1,JSON.stringify(sourceEdge));
      assert.equal(sourceEdge.rightPixelIsRow,true,JSON.stringify(sourceEdge));
    }
  } finally {await browser.setWindowSize(1100,900);}
});

test('compact main screen shows sources in priority order and preserves supported stores',async()=>{
  assert.equal(await browser.$('main h1').isExisting(),false);
  assert.deepEqual(await browser.$$('.source-row strong').map(row=>row.getText()),['SteamDB','FreeSteamKeys','GamerPower','Givee Club','Games for Farm','Zeros','Fanatical','Epic Games Store']);
  assert.equal(await browser.$('[data-source="freeSteamKeys"] .source-row div > span').getText(),'Steam');
  assert.equal(await browser.$('[data-source="giveeClub"] .source-row div > span').getText(),'Steam · Epic Games · GOG');
  assert.equal(await browser.$('[data-source="gamerPower"] .source-row div > span').getText(),'Steam · Epic Games · GOG');
  assert.equal(await browser.$('[data-source="zeros"] .source-row div > span').getText(),'Steam');
  assert.equal(await browser.$('[data-source="fanatical"] .source-row div > span').getText(),'Steam');
  assert.equal(await browser.$('[data-source="fanatical"] .source-row').getAttribute('aria-checked'),'true');
  assert.equal(await browser.$('.status-panel .header-button').isExisting(),true);
});

test('Fanatical is unavailable outside Windows while other sources remain editable',async()=>{
  await browser.url(server.url+'?platform=linux');
  await browser.$('.header-button').waitForEnabled();
  const row=browser.$('[data-source="fanatical"] .source-row');
  assert.equal(await row.isEnabled(),false);
  assert.match(await row.getText(),/only on Windows/);
  await browser.$('.header-button').click();
  await selectSettingsSection('sources');
  assert.equal(await browser.$('#source-enabled-fanatical').isEnabled(),false);
  assert.equal(await browser.$('#source-enabled-fanatical').isSelected(),false);
  assert.equal(await browser.$('#source-enabled-fanatical').getAttribute('aria-describedby'),'fanatical-hint');
  assert.equal(await browser.$('#check-interval-fanatical').isEnabled(),false);
  assert.equal(await browser.$('#source-enabled-freeSteamKeys').isEnabled(),true);
  assert.match(await browser.$('#fanatical-hint').getText(),/only on Windows/);
});

test('source display order supports dragging, keyboard changes, reset and the settings draft',async()=>{
  const mainOrder=()=>browser.$$('.source-list [data-source]').map(row=>row.getAttribute('data-source'));
  const settingsOrder=()=>browser.$$('#settings-panel-sources [data-source-setting]').map(row=>row.getAttribute('data-source-setting'));
  const editorOrder=()=>browser.$$('[data-testid="source-order-list"] [data-source-order-item]').map(row=>row.getAttribute('data-source-order-item'));
  const settingsDialog=browser.$('.settings-dialog');
  const edit=()=>browser.$('[data-testid="edit-source-order"]').click();
  const finish=()=>browser.$('[data-testid="finish-source-order"]').click();
  const reset=()=>browser.$('[data-testid="reset-source-order"]').click();
  const savedSettings=()=>browser.execute(()=>window.__uiTest.settings);
  const writes=()=>browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings'));
  const steamDb='[data-source-order-item="steamDb"]';
  const handle=steamDb+' [data-testid="source-order-handle"]';
  const moveDown=steamDb+' [data-testid="source-order-move-down"]';
  const movedOrder=[sourceIds[1],sourceIds[0],...sourceIds.slice(2)];
  const interval='#check-interval-steamDb';
  const dragTo=async(targetSelector,placement="center")=>{
    const points=await browser.execute((handle,targetSelector,placement)=>{
      const grip=document.querySelector(handle),row=document.querySelector(targetSelector);
      const source=grip.getBoundingClientRect(),target=row.getBoundingClientRect();
      const from={x:Math.round(source.left+source.width/2),y:Math.round(source.top+source.height/2)};
      let y=target.top+target.height/2;
      let dropArea=row;
      if(placement==="bottom") y=target.bottom-6;
      if(placement==="gap"){
        y=(target.bottom+row.nextElementSibling.getBoundingClientRect().top)/2;
        dropArea=row.parentElement;
      }
      const to={x:Math.round(target.left+target.width/2),y:Math.floor(y)};
      return { from,to,visible:grip.contains(document.elementFromPoint(from.x,from.y))&&dropArea.contains(document.elementFromPoint(to.x,to.y)) };
    },handle,targetSelector,placement);
    assert.equal(points.visible,true,JSON.stringify(points));
    const {from,to}=points;
    try {
      await browser.performActions([{type:'pointer',id:'source-order-browser-mouse',parameters:{pointerType:'mouse'},actions:[
        {type:'pointerMove',duration:0,origin:'viewport',...from},
        {type:'pointerDown',button:0},
        {type:'pointerMove',duration:120,origin:'viewport',x:from.x,y:from.y+12},
        {type:'pointerMove',duration:450,origin:'viewport',...to},
        {type:'pointerMove',duration:80,origin:'viewport',x:to.x+3,y:to.y},
        {type:'pause',duration:160},
        {type:'pointerUp',button:0},
      ]}]);
    } finally {
      await browser.releaseActions();
    }
  };

  assert.deepEqual(await mainOrder(),sourceIds);
  await browser.$('.header-button').click();
  await selectSettingsSection('sources');
  assert.deepEqual(await settingsOrder(),sourceIds);
  assert.equal(await browser.$('#source-enabled-steamDb').isSelected(),false);
  await edit();
  await browser.$(handle).waitForDisplayed();
  await dragTo(`[data-source-order-item="${sourceIds.at(-1)}"]`,"bottom");
  await browser.waitUntil(async()=>(await editorOrder()).at(-1)==='steamDb',{timeoutMsg:'Dragging the first grip below the last source'});
  assert.deepEqual(await editorOrder(),[...sourceIds.slice(1),sourceIds[0]]);
  await reset();
  await dragTo('[data-source-order-item="gamerPower"]',"gap");
  assert.deepEqual(await editorOrder(),[sourceIds[1],sourceIds[2],sourceIds[0],...sourceIds.slice(3)]);
  await reset();
  await dragTo('.settings-dialog-scrollable .dialog-header');
  assert.deepEqual(await editorOrder(),sourceIds);
  await browser.execute(selector=>document.querySelector(selector).focus(),handle);
  await browser.keys('ArrowDown');
  await browser.waitUntil(async()=>(await editorOrder())[0]===sourceIds[1]);
  assert.deepEqual(await editorOrder(),movedOrder);
  assert.equal(await browser.execute(selector=>document.activeElement.matches(selector),handle),true);
  await browser.keys('ArrowUp');
  await browser.waitUntil(async()=>(await editorOrder())[0]===sourceIds[0]);
  await finish();
  await waitForSettingFocus('edit-source-order');
  assert.equal(await browser.$('.settings-footer .dialog-actions .primary-button').isEnabled(),false);
  await browser.$(interval).setValue('47');
  await edit();
  assert.deepEqual(await editorOrder(),sourceIds);
  assert.equal(await browser.$(steamDb+' [data-testid="source-order-move-up"]').getAttribute('aria-disabled'),'true');
  assert.equal(await browser.$(`[data-source-order-item="${sourceIds.at(-1)}"] [data-testid="source-order-move-down"]`).getAttribute('aria-disabled'),'true');
  assert.equal(await browser.$(moveDown).getAttribute('aria-label'),'Move SteamDB down');
  await browser.execute(selector=>document.querySelector(selector).focus(),moveDown);
  await browser.keys('Enter');
  await browser.waitUntil(async()=>(await editorOrder())[0]===sourceIds[1]);
  assert.deepEqual(await editorOrder(),movedOrder);
  assert.equal(await browser.execute(selector=>document.activeElement.matches(selector),moveDown),true);
  await finish();
  await selectSettingsSection('network');
  await selectSettingsSection('sources');
  assert.deepEqual(await settingsOrder(),movedOrder);
  assert.equal(await browser.$('[data-source-setting="steamDb"] '+interval).getValue(),'47');
  assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(),'60');
  assert.equal(await browser.$('#source-enabled-steamDb').isSelected(),false);
  assert.deepEqual(await mainOrder(),sourceIds);
  assert.deepEqual(await writes(),[]);
  await saveOrCloseSettings();
  await browser.waitUntil(async()=>(await mainOrder())[0]===sourceIds[1]);
  assert.deepEqual(await mainOrder(),movedOrder);
  assert.deepEqual((await savedSettings()).sourceDisplayOrder,movedOrder);
  assert.equal((await savedSettings()).sourceCheckIntervals.steamDb,47);
  assert.equal((await savedSettings()).steamDbEnabled,false);

  await browser.$('.header-button').click();
  await edit();
  await reset();
  assert.deepEqual(await editorOrder(),sourceIds);
  await finish();
  assert.deepEqual(await settingsOrder(),sourceIds);
  assert.deepEqual(await mainOrder(),movedOrder);
  await browser.$('.settings-footer .dialog-actions .secondary-button').click();
  await browser.$('.settings-close-prompt').$('button=Discard changes').click();
  await settingsDialog.waitForExist({reverse:true});
  assert.deepEqual((await savedSettings()).sourceDisplayOrder,movedOrder);
  assert.equal((await writes()).length,1);

  await browser.$('.header-button').click();
  assert.deepEqual(await settingsOrder(),movedOrder);
  await edit();
  await reset();
  await finish();
  await saveOrCloseSettings();
  await browser.waitUntil(async()=>(await mainOrder())[0]===sourceIds[0]);
  assert.deepEqual(await mainOrder(),sourceIds);
  assert.deepEqual((await savedSettings()).sourceDisplayOrder,[]);
  assert.equal((await savedSettings()).sourceCheckIntervals.steamDb,47);
  assert.equal((await writes()).length,2);
});

test('existing Zeros error is retranslated after switching UI language without exposing diagnostics',async()=>{
  await browser.execute(()=>{window.__uiTest.settings.zerosEnabled=true;Object.assign(window.__uiTest.monitor,{
    lastError:'RAW_CONNECTION_REJECTED',lastFailureCount:1,
    sourceFailures:[{source:'zeros',message:'RAW_CONNECTION_REJECTED',reason:{code:'zerosConnectionLimit'}}],
    sourceStates:window.__uiTest.monitor.sourceStates.map(state=>state.source==='zeros'?{...state,phase:'error',lastError:{source:'zeros',message:'RAW_CONNECTION_REJECTED',reason:{code:'zerosConnectionLimit'}}}:state),
  });window.__uiTest.emit('monitor-changed');});
  await browser.waitUntil(async()=>await browser.$('[data-source="zeros"] .source-details').isExisting());
  await browser.$('[data-source="zeros"] summary').click();
  assert.match(await browser.$('[data-source="zeros"]').getText(),/Zeros rejected the connection/);
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  await browser.$('button=Русский').click();
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.waitUntil(async()=>(await browser.$('[data-source="zeros"]').getText()).includes('Zeros отклонил подключение'));
  assert.equal((await browser.$('.status-panel').getText()).includes('RAW_CONNECTION_REJECTED'),false);
  assert.equal(await browser.$('.connection-dot.error').isExisting(),true);
});

test('source checkbox actually changes checked state and mock settings', async () => {
  const source = await browser.$('[data-source="giveeClub"] .source-row');
  assert.equal(await source.getAttribute('aria-checked'), 'true');
  await source.click();
  await browser.waitUntil(async () => await source.getAttribute('aria-checked') === 'false');
  const writes = await browser.execute(() => window.__uiTest.calls.filter(call => call.command === 'update_settings'));
  assert.equal(writes.length, 1);
  assert.equal(writes[0].args.settings.giveeClubEnabled, false);
});

test('Zeros preserves the saved disabled state and can be re-enabled in settings', async () => {
  const source=await browser.$('[data-source="zeros"] .source-row');
  assert.equal(await source.getAttribute('aria-checked'),'false');
  assert.equal(await source.getAttribute('title'),null);
  await browser.$('.header-button').click();
  await selectSettingsSection('sources');
  const toggle=browser.$('#source-enabled-zeros');
  assert.equal(await toggle.isSelected(),false);
  await toggle.click();
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.waitUntil(async ()=>(await source.getAttribute('aria-checked'))==='true');
  const writes=await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings'));
  assert.equal(writes.at(-1).args.settings.zerosEnabled,true);
  const report=process.env.GIVEAWAY_SCOUT_BROWSER_REPORT;
  if(report) {
    await mkdir(report,{recursive:true});
    const frame=await browser.execute(()=>({width:outerWidth-innerWidth,height:outerHeight-innerHeight}));
    for(const language of ['en','ru']) {
      if(language==='ru') {
        await browser.$('.header-button').click();
        await selectSettingsSection('application');
        await browser.$('button=Русский').click();
        await saveOrCloseSettings();
      }
      await browser.$('.header-button').click();
      await selectSettingsSection('sources');
      for(const [width,height] of [[1100,740],[760,600]]) {
        await browser.setWindowSize(width+frame.width,height+frame.height);
        assert.deepEqual(await browser.execute(()=>[innerWidth,innerHeight]),[width,height]);
        await browser.$('[data-source-setting="zeros"]').scrollIntoView({block:'center'});
        await browser.saveScreenshot(path.join(report,`${language}-${width}x${height}-zeros-settings.png`));
      }
      await browser.$('.settings-footer .dialog-actions .secondary-button').click();
      await browser.$('[role="dialog"]').waitForExist({reverse:true});
    }
    await browser.setWindowSize(1100,900);
  }
});

test('FreeSteamKeys is enabled by default and its main/settings toggles stay in sync after saving',async()=>{
  const source=await browser.$('[data-source="freeSteamKeys"] .source-row');
  assert.equal(await source.getAttribute('aria-checked'),'true');
  await source.click();
  await browser.waitUntil(async()=>await source.getAttribute('aria-checked')==='false');
  await browser.$('.header-button').click();
  let checkbox=await browser.$('[role="dialog"]').$('#source-enabled-freeSteamKeys');
  assert.equal(await checkbox.isSelected(),false);
  await checkbox.click();
  assert.equal(await browser.$('.settings-draft-status').getText(),'You have unsaved changes');
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.waitUntil(async()=>await source.getAttribute('aria-checked')==='true');
  const writes=await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings'));
  assert.deepEqual(writes.map(call=>call.args.settings.freeSteamKeysEnabled),[false,true]);
  assert.equal(writes.at(-1).args.settings.zerosEnabled,false);
  assert.equal(writes.at(-1).args.settings.steamNotificationsEnabled,true);
  await browser.$('.header-button').click();
  checkbox=await browser.$('[role="dialog"]').$('#source-enabled-freeSteamKeys');
  assert.equal(await checkbox.isSelected(),true);
});

test('GamerPower starts disabled and links to the provider in settings',async()=>{
  const source=browser.$('[data-source="gamerPower"] .source-row');
  assert.equal(await source.getAttribute('aria-checked'),'false');
  await browser.$('.header-button').click();
  const toggle=browser.$('#source-enabled-gamerPower');
  const credit=browser.$('[data-source-setting="gamerPower"] a');
  assert.equal(await toggle.isSelected(),false);
  assert.equal(await credit.getAttribute('href'),'https://www.gamerpower.com/');
  assert.match(await credit.getText(),/GamerPower\.com/);
  await toggle.scrollIntoView({block:'center'});
  await toggle.click();
  await saveOrCloseSettings();
  await browser.waitUntil(async()=>await source.getAttribute('aria-checked')==='true');
  await source.scrollIntoView({block:'center'});
  await source.click();
  await browser.waitUntil(async()=>await source.getAttribute('aria-checked')==='false');
});

test('Epic Games Store needs an explicit country before enabling',async()=>{
  const row=browser.$('[data-source="epicGamesStore"] .source-row');
  await row.scrollIntoView({block:'center'});
  assert.equal(await row.getAttribute('aria-checked'),'false');
  await row.click();
  await waitForSettingFocus('epic-games-country');
  const country=browser.$('#epic-games-country');
  assert.equal(await country.getAttribute('data-value'),'');
  await browser.$('#source-enabled-epicGamesStore').click();
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
  assert.equal(await country.getAttribute('aria-invalid'),'true');
  await country.click();
  const option=browser.$('[role="option"][data-value="US"]');
  await option.scrollIntoView({block:'center'});
  await option.click();
  await saveOrCloseSettings();
  await browser.waitUntil(async()=>await row.getAttribute('aria-checked')==='true');
  assert.deepEqual(await browser.execute(()=>({enabled:window.__uiTest.settings.epicGamesStoreEnabled,country:window.__uiTest.settings.epicGamesCountry})),{enabled:true,country:'US'});
});

test('main header only opens settings while checks and history remain usable',async()=>{
  await browser.url(server.url+'?history');
  await browser.$('.header-button').waitForEnabled();
  const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
  try {
    for(const [width,height] of [[1100,740],[960,600]]) {
      await browser.setWindowSize(width,height+chromeHeight);
      assert.equal(await browser.execute(()=>document.documentElement.scrollWidth>innerWidth),false);
      assert.deepEqual(await browser.$$('.status-actions button').map(button=>button.getText()),['Settings']);
      const settings=browser.$('.status-actions .header-button');
      await settings.click();
      await selectSettingsSection('sources');
      assert.equal(await browser.$$('[role="tab"][data-settings-section]').length,6);
      await browser.$('.settings-footer .dialog-actions .secondary-button').click();
      await browser.$('.settings-dialog').waitForExist({reverse:true});
      assert.equal(await browser.$('.source-actions .primary-button').isEnabled(),true);
      await browser.$('[data-notification-id="0"] .history-open').waitForDisplayed();
    }
    await browser.$('[data-notification-id="0"] .history-open').click();
    await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.openedNotificationUrl)==='https://givee.club/event/0');
    await browser.$('.source-actions .primary-button').click();
    await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='check_now')));
  } finally {await browser.setWindowSize(1100,900);}
});

test('FreeSteamKeys error translates without repeating its heading or exposing diagnostics',async()=>{
  await browser.execute(()=>Object.assign(window.__uiTest.monitor,{
    lastError:'RAW_FSK_DIAGNOSTIC',lastFailureCount:1,
    sourceFailures:[{source:'freeSteamKeys',message:'RAW_FSK_DIAGNOSTIC',reason:{code:'http',status:429}}],
    sourceStates:window.__uiTest.monitor.sourceStates.map(state=>state.source==='freeSteamKeys'?{...state,phase:'error',lastError:{source:'freeSteamKeys',message:'RAW_FSK_DIAGNOSTIC',reason:{code:'http',status:429}}}:state),
  }));
  await browser.waitUntil(async()=>await browser.$('[data-source="freeSteamKeys"] .source-details').isExisting());
  await browser.$('[data-source="freeSteamKeys"] summary').click();
  assert.equal(await browser.$('[data-source="freeSteamKeys"] .source-details .setting-error').getText(),'The website limited the number of requests (HTTP 429).');
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  await browser.$('button=Русский').click();
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  const message=await browser.$('[data-source="freeSteamKeys"]').getText();
  assert.equal(await browser.$('[data-source="freeSteamKeys"] .source-details .setting-error').getText(),'Сайт ограничил число запросов (HTTP 429).');
  assert.equal(message.includes('FreeSteamKeys:'),false);
  assert.equal(message.includes('RAW_FSK_DIAGNOSTIC'),false);
  assert.equal(await browser.$$('[data-source="freeSteamKeys"] .source-details p').length,1);
  assert.equal((await browser.$('.status-panel').getText()).includes('RAW_FSK_DIAGNOSTIC'),false);
});

test('Escape asks before discarding changes; keep editing, save and discard all work', async () => {
  await browser.$('.header-button').click();
  await browser.$('[role="dialog"]').waitForDisplayed();
  assert.equal(await browser.$('.settings-draft-status').getText(),'No changes');
  await browser.$('#check-interval-freeSteamKeys').setValue('90');
  assert.equal(await browser.$('.settings-draft-status').getText(),'You have unsaved changes');
  await browser.keys('Escape');
  await browser.$('.settings-close-prompt').waitForDisplayed();
  assert.equal(await browser.$('[role="dialog"]').isDisplayed(),true);
  await browser.$('button=Keep editing').click();
  assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(),'90');
  await browser.$('.dialog-header .icon-button').click();
  await browser.$('.settings-close-prompt').waitForDisplayed();
  await browser.keys('Escape');
  await browser.$('.settings-close-prompt').waitForExist({reverse:true});
  await browser.$('.settings-footer .dialog-actions .secondary-button').click();
  await browser.$('button=Discard changes').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.equal(await browser.execute(() => window.__uiTest.calls.some(call => call.command === 'update_settings')), false);
  await browser.$('.header-button').click();
  assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(),'60');
  await browser.$('#check-interval-freeSteamKeys').setValue('90');
  await browser.keys('Escape');
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.equal(await browser.execute(() => window.__uiTest.calls.filter(call => call.command === 'update_settings').at(-1).args.settings.sourceCheckIntervals.freeSteamKeys),90);
});

test('source intervals default to one hour and persist independently in settings', async () => {
  const intervals = {freeSteamKeys:15,giveeClub:120,gamesForFarm:45,zeros:90,gamerPower:35,epicGamesStore:50,steamDb:75,fanatical:30};
  await browser.$('.header-button').click();
  assert.deepEqual(await browser.$$('.source-interval-settings input[type="checkbox"]').map(input=>input.getAttribute('id')), sourceIds.map(source=>'source-enabled-'+source));
  for (const [source, minutes] of Object.entries(intervals)) {
    const input = await browser.$('#check-interval-'+source);
    assert.equal(await input.getValue(),'60');
    assert.equal(await input.isEnabled(),true);
    await input.setValue(String(minutes));
  }
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  const written = await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings').at(-1).args.settings);
  assert.deepEqual(written.sourceCheckIntervals,intervals);
  assert.equal(written.checkIntervalMinutes,60);
  assert.equal(written.zerosEnabled,false);
  assert.equal(written.gamerPowerEnabled,false);
  assert.equal(written.epicGamesStoreEnabled,false);
  assert.equal(written.epicGamesCountry,null);
  assert.equal(written.steamDbEnabled,false);
  assert.equal(await browser.$('.source-list .source-interval').isExisting(),false);
  await browser.$('.header-button').click();
  assert.equal(await browser.$('.settings-draft-status').getText(),'No changes');
  for (const [source, minutes] of Object.entries(intervals)) assert.equal(await browser.$('#check-interval-'+source).getValue(),String(minutes));
});

test('every source interval enforces whole minutes from 5 to 1440 and validation focuses the affected field', async () => {
  await browser.$('.header-button').click();
  for (const source of sourceIds) {
    const input=await browser.$('#check-interval-'+source);
    for (const value of ['4','1441','5.5','']) {
      await input.setValue(value);
      assert.equal(await input.getAttribute('aria-invalid'),'true');
      assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
    }
    await browser.$('.settings-validation-link').click();
    await waitForSettingFocus('check-interval-'+source);
    assert.equal(await browser.execute(()=>document.activeElement?.id),'check-interval-'+source);
    for (const value of ['5','1440']) {
      await input.setValue(value);
      assert.equal(await input.getAttribute('aria-invalid'),'false');
      assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),true);
    }
    await input.setValue('60');
  }
  assert.equal(await browser.$('.settings-draft-status').getText(),'No changes');
});

test('invalid interval disables Save and focus can leave the input', async () => {
  await browser.$('.header-button').click();
  const input = await browser.$('#check-interval-freeSteamKeys');
  await input.setValue('1');
  assert.equal(await input.getAttribute('aria-invalid'), 'true');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(), false);
  await browser.keys('Tab');
  assert.equal(await browser.execute(() => document.activeElement?.id === 'check-interval-freeSteamKeys'), false);
  await browser.$('.dialog-header .icon-button').click();
  await browser.$('button=Discard changes').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
});

test('settings navigation and fixed actions stay reachable in both languages and window sizes',async()=>{
  try {
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
    for(const language of ['en','ru']) {
      if(language==='ru') {
        await browser.$('.header-button').click();await selectSettingsSection('application');
        await browser.$('button=Русский').click();await saveOrCloseSettings();
      }
      for(const [width,height] of [[1100,740],[760,600]]) {
        await browser.setWindowSize(width,height+chromeHeight);
        await browser.$('.header-button').click();
        assert.equal(await browser.$$('[role="tab"][data-settings-section]').length,6);
        assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
        let scrollingPanels=0;
        for(const section of ['sources','notifications','application','network','diagnostics','updatesData']) {
          await selectSettingsSection(section);
          if(section==='sources') {
            assert.equal(await browser.$('#source-enabled-fanatical').getAttribute('aria-describedby'),null);
            assert.equal(await browser.$('[data-source-setting="zeros"] .source-setting-note, [data-source-setting="fanatical"] .source-setting-note').isExisting(),false);
          }
          if(section==='notifications') assert.equal(await browser.$('.store-notification-options ~ details').isExisting(),false);
          if(section==='application') assert.equal(await browser.$('[aria-labelledby="language-heading"] .setting-hint').isExisting(),false);
          if(section==='diagnostics') {
            const details=browser.$('.settings-technical-details');
            if(await details.getAttribute('open')===null) await details.$('summary').click();
          }
          const geometry=await browser.execute(()=>{
            const body=document.querySelector('.settings-content'),footer=document.querySelector('.settings-footer'),header=document.querySelector('.dialog-header');
            const nav=document.querySelector('[role="tablist"]'),modal=document.querySelector('.settings-dialog');
            const before={footer:footer.getBoundingClientRect().top,header:header.getBoundingClientRect().top,nav:nav.getBoundingClientRect().top};
            body.scrollTop=body.scrollHeight;
            const bounds=element=>{const r=element.getBoundingClientRect();return {top:r.top,bottom:r.bottom,left:r.left,right:r.right,width:r.width,centerY:r.top+r.height/2};};
            return {before,after:{footer:footer.getBoundingClientRect().top,header:header.getBoundingClientRect().top,nav:nav.getBoundingClientRect().top},body:bounds(body),footer:bounds(footer),header:bounds(header),nav:bounds(nav),modal:bounds(modal),
              footerStatus:bounds(document.querySelector('.settings-footer-status')),footerActions:bounds(document.querySelector('.dialog-actions')),
              overflow:body.scrollHeight>body.clientHeight,visiblePanels:[...document.querySelectorAll('[role="tabpanel"]')].filter(panel=>panel.getClientRects().length>0).length,viewport:{width:innerWidth,height:innerHeight},pageOverflow:document.documentElement.scrollWidth>innerWidth||document.documentElement.scrollHeight>innerHeight};
          });
          if(geometry.overflow) scrollingPanels++;
          assert.equal(geometry.visiblePanels,1,JSON.stringify(geometry));
          assert.equal(geometry.pageOverflow,false,JSON.stringify(geometry));
          for(const key of ['footer','header','nav']) assert.ok(Math.abs(geometry.before[key]-geometry.after[key])<1,JSON.stringify(geometry));
          assert.ok(geometry.header.top>=0&&geometry.footer.bottom<=geometry.viewport.height,JSON.stringify(geometry));
          assert.ok(geometry.nav.right<=geometry.body.left+1&&geometry.nav.bottom<=geometry.footer.top+1,JSON.stringify(geometry));
          assert.ok(Math.abs(geometry.footerStatus.centerY-geometry.footerActions.centerY)<=1,JSON.stringify(geometry));
          assert.ok(geometry.footerStatus.right<=geometry.footerActions.left-8,JSON.stringify(geometry));
          assert.equal(Math.round(geometry.nav.width),width>820?164:148,'the existing sidebar width is preserved');
          assert.ok(geometry.modal.width<=geometry.viewport.width-16,JSON.stringify(geometry));
        }
        if(height<=600)assert.ok(scrollingPanels>=1,'long settings remain independently scrollable in the smaller window');
        await selectSettingsSection('sources');
        for(const source of sourceIds) {
          const input=browser.$('#check-interval-'+source);await input.scrollIntoView({block:'center'});
          assert.equal(await input.isDisplayed(),true);
        }
        await browser.keys('Escape');await browser.$('[role="dialog"]').waitForExist({reverse:true});
      }
    }
  } finally {await browser.setWindowSize(1100,900);}
});

test('save error remains in the fixed footer and the draft can be retried',async()=>{
  await browser.$('.header-button').click();
  await browser.$('#check-interval-freeSteamKeys').setValue('90');
  await browser.execute(()=>window.__uiTest.failSettingsWrites=1);
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('.settings-footer .dialog-error').waitForDisplayed();
  assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(),'90');
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
});

test('saving locks the draft and all close routes until the write completes',async()=>{
  await browser.$('.header-button').click();
  await browser.$('#check-interval-freeSteamKeys').setValue('90');
  await browser.execute(()=>window.__uiTest.pauseSettingsWrite=true);
  await browser.$('.dialog-actions .primary-button').click();
  await browser.waitUntil(async()=>await browser.$('[role="dialog"]').getAttribute('aria-busy')==='true');
  assert.equal(await browser.$('.dialog-header .icon-button').isEnabled(),false);
  assert.equal(await browser.$('.settings-footer .dialog-actions .secondary-button').isEnabled(),false);
  assert.equal(await browser.execute(()=>document.querySelector('.settings-content').inert),true);
  for(const tab of await browser.$$('[role="tab"][data-settings-section]')) assert.equal(await tab.isEnabled(),false);
  await browser.keys('Escape');
  await browser.execute(()=>document.querySelector('.modal-backdrop').dispatchEvent(new MouseEvent('mousedown',{bubbles:true})));
  assert.equal(await browser.$('[role="dialog"]').isDisplayed(),true);
  assert.equal(await browser.$('.settings-close-prompt').isExisting(),false);
  await browser.execute(()=>window.__uiTest.finishSettingsWrite());
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.equal(await browser.execute(()=>window.__uiTest.calls.filter(c=>c.command==='update_settings').length),1);
});

test('footer validation link focuses the invalid field without hiding the footer',async()=>{
  await browser.$('.header-button').click();
  await selectSettingsSection('network');
  await browser.$('#http-retries').setValue('8');
  await selectSettingsSection('sources');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
  await browser.$('.settings-validation-link').click();
  await waitForSettingFocus('http-retries');
  assert.equal(await browser.$('[data-settings-section="network"]').getAttribute('aria-selected'),'true');
  assert.equal(await browser.execute(()=>document.activeElement?.id),'http-retries');
  await browser.$('#http-retries').setValue('2');
  await browser.$('.dialog-header .icon-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
});

test('section keyboard navigation and background refresh preserve one draft until Save',async()=>{
  await browser.$('.header-button').click();
  const sourceTab=browser.$('[data-settings-section="sources"]');
  await sourceTab.click();
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
  await browser.keys('End');
  assert.equal(await browser.$('[data-settings-section="updatesData"]').getAttribute('aria-selected'),'true');
  await waitForSettingFocus('settings-tab-updatesData');
  await browser.keys('Home');
  assert.equal(await sourceTab.getAttribute('aria-selected'),'true');
  await browser.keys('ArrowDown');
  assert.equal(await browser.$('[data-settings-section="notifications"]').getAttribute('aria-selected'),'true');
  await waitForSettingFocus('settings-tab-notifications');
  await browser.keys('ArrowUp');
  assert.equal(await sourceTab.getAttribute('aria-selected'),'true');
  assert.equal(await browser.$$('[role="tab"][tabindex="0"]').length,1);
  await browser.$('#check-interval-freeSteamKeys').setValue('17');
  await selectSettingsSection('notifications');
  await browser.$('#settings-panel-notifications').$('label*=GOG').$('input').click();
  await selectSettingsSection('application');
  await browser.$('#keep-running-in-tray').click();
  await selectSettingsSection('network');
  await browser.$('#http-timeout').setValue('55');
  await selectSettingsSection('diagnostics');
  await browser.$('#log-file-size').setValue('3');
  await selectSettingsSection('updatesData');
  await browser.$('#automatic-update-checks').click();
  await browser.execute(()=>{
    window.__uiTest.monitor.lastSuccessfulCheckUtc='2026-11-07T08:00:00Z';
    window.__uiTest.emit('monitor-changed');
  });
  await browser.waitUntil(async()=>await browser.execute(()=>document.querySelector('.status-panel').textContent.includes('Last successful check')));
  assert.equal(await browser.$('#automatic-update-checks').isSelected(),false);
  assert.equal(await browser.$('.settings-draft-status').getText(),'You have unsaved changes');
  assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='update_settings')),false);
  await selectSettingsSection('sources');
  assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(),'17');
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  const writes=await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings'));
  assert.equal(writes.length,1);
  const saved=writes[0].args.settings;
  assert.equal(saved.sourceCheckIntervals.freeSteamKeys,17);
  assert.equal(saved.gogNotificationsEnabled,false);
  assert.equal(saved.keepRunningInTray,true);
  assert.equal(saved.httpTimeoutSeconds,55);
  assert.equal(saved.logMaxFileSizeMb,3);
  assert.equal(saved.automaticUpdateChecks,false);
  await browser.$('.header-button').click();
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
  await browser.$('#check-interval-freeSteamKeys').setValue('18');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),true);
  await browser.$('#check-interval-freeSteamKeys').setValue('17');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
});

test('log levels are independent, can all be disabled and apply only on save',async()=>{
  const save=()=>browser.$('.settings-footer .dialog-actions .primary-button');
  const open=async()=>{
    await browser.$('.header-button').click();
    await selectSettingsSection('diagnostics');
  };
  const enabled=()=>browser.execute(()=>Array.from(
    document.querySelectorAll('.log-level-options input:checked'), input=>input.id.slice('log-level-'.length)));
  const saved=async()=> (await browser.execute(()=>window.__uiTest.settings)).logLevels;
  await open();
  assert.deepEqual(await enabled(),['error','warn','info','debug']);
  await browser.$('#log-level-warn').click();
  assert.deepEqual(await enabled(),['error','info','debug']);
  assert.equal(await save().isEnabled(),true);
  await browser.$('#log-level-warn').click();
  assert.equal(await save().isEnabled(),false);
  for(const key of ['error','warn','info','debug']) await browser.$('#log-level-'+key).click();
  assert.deepEqual(await enabled(),[]);
  assert.match(await browser.$('#log-levels-hint').getText(),/All levels are off/);
  assert.equal(await save().isEnabled(),true);
  assert.deepEqual(await saved(),{error:true,warn:true,info:true,debug:true});
  await saveOrCloseSettings();
  assert.deepEqual(await saved(),{error:false,warn:false,info:false,debug:false});
  await open();
  assert.deepEqual(await enabled(),[]);
  assert.equal(await browser.$('.logging-restart-required').isExisting(),false);
  await browser.$('#log-level-debug').click();
  await saveOrCloseSettings();
  assert.deepEqual(await saved(),{error:false,warn:false,info:false,debug:true});
});

test('validation finds invalid fields in other sections without losing the draft',async()=>{
  await browser.$('.header-button').click();
  await browser.$('#check-interval-freeSteamKeys').setValue('4');
  await selectSettingsSection('diagnostics');
  await browser.$('#log-file-size').setValue('0');
  await selectSettingsSection('updatesData');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false);
  await browser.$('.settings-validation-link').click();
  await waitForSettingFocus('check-interval-freeSteamKeys');
  assert.equal(await browser.$('[data-settings-section="sources"]').getAttribute('aria-selected'),'true');
  assert.equal(await browser.execute(()=>document.activeElement?.id),'check-interval-freeSteamKeys');
  await browser.$('#check-interval-freeSteamKeys').setValue('60');
  await selectSettingsSection('notifications');
  await browser.$('.settings-validation-link').click();
  await waitForSettingFocus('log-file-size');
  assert.equal(await browser.$('[data-settings-section="diagnostics"]').getAttribute('aria-selected'),'true');
  assert.equal(await browser.execute(()=>document.activeElement?.id),'log-file-size');
  assert.equal(await browser.$('#log-file-size').getValue(),'0');
  await browser.$('#log-file-size').setValue('5');
  assert.equal(await browser.$('.dialog-actions .primary-button').isEnabled(),false,'restoring all values clears the dirty state');
  assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='update_settings')),false);
});

test('startup-in-tray and close-to-tray checkboxes save independently',async()=>{
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  assert.equal(await browser.$('#start-in-tray').isSelected(),false);
  assert.equal(await browser.$('#start-in-tray').isEnabled(),false);
  await browser.$('#start-at-login').click();
  assert.equal(await browser.$('#start-in-tray').isEnabled(),true);
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  for(const startup of [false,true]) {
    for(const close of [false,true]) {
      await browser.$('.header-button').click();
      await selectSettingsSection('application');
      for(const [id,value] of [['start-in-tray',startup],['keep-running-in-tray',close]]) {
        const input=await browser.$(`#${id}`);
        if(await input.isSelected()!==value) await input.click();
      }
      await saveOrCloseSettings();
      const saved=await browser.execute(()=>window.__uiTest.calls.filter(c=>c.command==='update_settings').at(-1).args.settings);
      assert.equal(saved.startInTray,startup);
      assert.equal(saved.keepRunningInTray,close);
      await browser.$('.header-button').click();
      await selectSettingsSection('application');
      assert.equal(await browser.$('#start-in-tray').isSelected(),startup);
      assert.equal(await browser.$('#keep-running-in-tray').isSelected(),close);
      await browser.keys('Escape');
      await browser.$('[role="dialog"]').waitForExist({reverse:true});
    }
  }
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  await browser.$('#start-at-login').click();
  assert.equal(await browser.$('#start-in-tray').isEnabled(),false);
  assert.equal(await browser.$('#keep-running-in-tray').isEnabled(),true);
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  assert.equal(await browser.$('#start-in-tray').isEnabled(),false);
  await browser.$('#start-at-login').click();
  assert.equal(await browser.$('#start-in-tray').isEnabled(),true);
  assert.equal(await browser.$('#start-in-tray').isSelected(),true);
});

test('history fills the window while sources stay compact and long checkbox labels do not shrink inputs',async()=>{
  try {
    await browser.url(server.url+'?history');
    await browser.$('.history-item:first-child').waitForDisplayed();
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
    for(const [width,height] of [[960,720],[1100,900],[960,600]]) {
      await browser.setWindowSize(width,height+chromeHeight);
      const geometry=await browser.execute(()=>{
        const card=document.querySelector('.history-card').getBoundingClientRect();
        const sources=document.querySelector('.sources-card').getBoundingClientRect();
        const actions=document.querySelector('.source-actions').getBoundingClientRect();
        const list=document.querySelector('.history-list');
        const sourcesList=document.querySelector('.source-list');
        return {bottom:card.bottom,sourcesBottom:sources.bottom,viewport:innerHeight,
          actionsBottom:actions.bottom,
          sourceEmptySpace:sourcesList.getBoundingClientRect().bottom-sourcesList.lastElementChild.getBoundingClientRect().bottom,
          padding:parseFloat(getComputedStyle(document.querySelector('.app-shell')).paddingBottom),
          pageScroll:document.documentElement.scrollHeight>innerHeight,
          listScroll:list.scrollHeight>list.clientHeight};
      });
      assert.ok(Math.abs(geometry.viewport-geometry.bottom-geometry.padding)<2,JSON.stringify(geometry));
      assert.ok(geometry.sourcesBottom<=geometry.bottom+1,JSON.stringify(geometry));
      assert.ok(geometry.sourceEmptySpace<=1,JSON.stringify(geometry));
      assert.ok(geometry.actionsBottom<geometry.sourcesBottom,JSON.stringify(geometry));
      assert.equal(geometry.pageScroll,false);
      assert.equal(geometry.listScroll,true);
    }
    await browser.$('.header-button').click();
    await selectSettingsSection('application');
  await browser.$('button=Русский').click();
    const widths=await browser.execute(()=>Array.from(document.querySelectorAll('.check-setting-details input')).filter(input=>input.getClientRects().length>0).map(input=>input.getBoundingClientRect().width));
    assert.ok(widths.length>=3);
    assert.ok(widths.every(width=>width===17),JSON.stringify(widths));
  } finally { await browser.setWindowSize(1100,900); }
});

test('valid interval saves into isolated in-memory settings', async () => {
  await browser.$('.header-button').click();
  await browser.$('#check-interval-freeSteamKeys').setValue('90');
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.$('.header-button').click();
  assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(), '90');
});

test('main check has hover feedback and notification testing works only in settings with pending and retry feedback', async () => {
  const primary = await browser.$('.source-actions .primary-button');
  assert.equal(await browser.$$('.source-actions button').length,1);
  assert.equal(await browser.$('.sources-card .test-notification-button').isExisting(),false);
  await browser.$('.header-button').moveTo();
  const layout = await browser.execute(() => {
    const first = document.querySelector('.source-actions .primary-button');
    return {
      firstCursor: getComputedStyle(first).cursor,
      firstColor: getComputedStyle(first).backgroundColor,
    };
  });
  assert.equal(layout.firstCursor, 'pointer');
  await primary.moveTo();
  await browser.waitUntil(async () => await browser.execute(() => getComputedStyle(document.querySelector('.source-actions .primary-button')).backgroundColor) !== layout.firstColor);
  await browser.$('.header-button').click();
  await selectSettingsSection('notifications');
  const secondary=browser.$('.notification-test .test-notification-button');
  await secondary.scrollIntoView({block:'center'});
  await browser.$('.dialog-header').moveTo();
  const settingsButton=await browser.execute(()=>{
    const button=document.querySelector('.notification-test .test-notification-button');
    return {cursor:getComputedStyle(button).cursor,color:getComputedStyle(button).backgroundColor};
  });
  assert.equal(settingsButton.cursor,'pointer');
  await secondary.moveTo();
  await browser.waitUntil(async()=>await browser.execute(()=>getComputedStyle(document.querySelector('.notification-test .test-notification-button')).backgroundColor)!==settingsButton.color);
  await browser.execute(()=>{window.__uiTest.pauseTestNotification=true;});
  await secondary.click();
  await browser.waitUntil(async()=>!(await secondary.isEnabled()));
  assert.equal(await secondary.getText(),'Sending…');
  assert.equal(await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='send_test_notification').length),1);
  await browser.execute(()=>{window.__uiTest.pauseTestNotification=false;window.__uiTest.finishTestNotification();});
  await secondary.waitForEnabled();
  await browser.$('.notification-test [role="status"]').waitForDisplayed();
  assert.equal(await browser.$('.notification-test [role="status"]').getText(),'The test system notification was sent.');
  await browser.execute(()=>{window.__uiTest.failTestNotifications=1;});
  await secondary.click();
  await browser.$('.notification-test .error[role="alert"]').waitForDisplayed();
  assert.equal(await browser.$('.notification-test .error[role="alert"]').getText(),'The system notification could not be shown.');
  await secondary.click();
  await browser.$('.notification-test [role="status"]').waitForDisplayed();
  assert.equal(await browser.$('.notification-test [role="alert"]').isExisting(),false);
  const calls=await browser.execute(()=>window.__uiTest.calls);
  assert.equal(calls.filter(call=>call.command==='send_test_notification').length,3);
  assert.equal(calls.some(call=>call.command==='update_settings'),false,'testing notifications does not save a settings draft');
  await browser.keys('Escape');
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.equal(await browser.$('.sources-card .monitor-message').isExisting(),false);
  await browser.$('.header-button').click();
  await selectSettingsSection('notifications');
  assert.equal(await browser.$('.notification-test .monitor-message').isExisting(),false,'feedback resets when settings reopen');
});


test('GOG filter can be saved, reopened and re-enabled in both languages',async()=>{
  await browser.$('.header-button').click();
  await selectSettingsSection('notifications');
  const gog=()=>browser.$('[role="dialog"]').$('label*=GOG').$('input');
  assert.equal(await gog().isSelected(),true);
  await gog().click();
  assert.equal(await browser.$('.settings-draft-status').getText(),'You have unsaved changes');
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  let writes=await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings'));
  assert.equal(writes.at(-1).args.settings.gogNotificationsEnabled,false);
  assert.equal(writes.at(-1).args.settings.steamNotificationsEnabled,true);
  assert.equal(writes.at(-1).args.settings.epicGamesNotificationsEnabled,true);
  await browser.$('.header-button').click();
  await selectSettingsSection('notifications');
  assert.equal(await gog().isSelected(),false);
  await selectSettingsSection('application');
  await browser.$('button=Русский').click();
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.$('.header-button').click();
  await selectSettingsSection('notifications');
  const russianGog=await browser.$('[role="dialog"]').$('label*=GOG').$('input');
  assert.equal(await russianGog.isSelected(),false);
  await russianGog.click();
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  writes=await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings'));
  assert.equal(writes.at(-1).args.settings.gogNotificationsEnabled,true);
});

test('notification history shows Steam, Epic Games, GOG and an explicit unknown platform',async()=>{
  await browser.url(server.url+'?history');
  await browser.$('.history-item:first-child').waitForDisplayed();
  const rows=await browser.$$('.history-item small');
  for(const [index,name] of ['Steam','Epic Games','GOG','Unknown platform'].entries()) {
    assert.equal(await rows[index].getText(),name+' · Givee Club · Giveaway');
  }
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  await browser.$('button=Русский').click();
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.match(await browser.$('.history-item:nth-child(3) small').getText(),/^GOG ·/);
  assert.match(await browser.$('.history-item:nth-child(4) small').getText(),/^Платформа не определена ·/);
});

test('mobile history survives filtering and dates stay independent of the interface language',async()=>{
  await browser.url(server.url+'?mobile');
  const row=browser.$('[data-notification-id="mobile-1"]');
  await row.waitForDisplayed();
  const received=row.$('.history-item-actions time');
  const original=await received.getAttribute('datetime');
  assert.equal(await row.$('small').getText(),'Epic Games · Android, iOS · GamerPower · Giveaway');
  await browser.$('.header-button').waitForEnabled();
  await browser.$('.header-button').click();
  await selectSettingsSection('notifications');
  const mobile=browser.$('#notifications-mobile-games');
  assert.equal(await mobile.isSelected(),false);
  await mobile.click();
  await selectSettingsSection('application');
  const preview=browser.$('#date-time-preview');
  assert.equal(await preview.getText(),'12/18/2026, 6:05 PM');
  for(const [id,value] of [['date-format','ymd'],['time-format','h24']]) {
    await browser.$('#'+id).click();
    await browser.$('[role="option"][data-value="'+value+'"]').click();
  }
  assert.equal(await preview.getText(),'2026-12-18, 18:05');
  assert.equal(await browser.execute(()=>window.__uiTest.settings.mobileGamesNotificationsEnabled),false);
  await saveOrCloseSettings();
  assert.equal(await received.getText(),'2026-01-09, 18:05');
  assert.equal(await row.$('.history-expiry').getText(),'Until 2026-01-10, 00:05');
  await browser.$('.header-button').click();
  await selectSettingsSection('notifications');
  assert.equal(await browser.$('#notifications-mobile-games').isSelected(),true);
  await selectSettingsSection('application');
  await browser.$('button=Русский').click();
  await saveOrCloseSettings();
  assert.equal(await received.getAttribute('datetime'),original);
  assert.equal(await received.getText(),'2026-01-09, 18:05');
  assert.equal(await row.$('.history-expiry').getText(),'До 2026-01-10, 00:05');
  assert.match(await browser.$('.status-panel').getText(),/2026-01-09, 18:05/);
  assert.equal(await row.$('small').getText(),'Epic Games · Android, iOS · GamerPower · Раздача');
});

test('hidden Games for Farm history and setting stay neutral at both window sizes',async()=>{
  try {
    await browser.url(server.url+'?hiddenAdult');
    const giveaway=browser.$('[data-notification-id="hidden-giveaway"]');
    const raffle=browser.$('[data-notification-id="hidden-raffle"]');
    const action=giveaway.$('.history-open');
    const optionSelector='#settings-panel-notifications #notifications-hidden-adult-gff';
    const captionSelector=optionSelector+' + span strong';
    await action.waitForDisplayed();
    assert.equal(await giveaway.$('strong').getText(),'New 18+ giveaway');
    assert.equal(await raffle.$('strong').getText(),'New 18+ raffle');
    assert.equal(await action.getAttribute('title'),'Open giveaway list');
    await browser.$('.header-button').click();
    await selectSettingsSection('notifications');
    const option=browser.$(optionSelector);
    const caption=browser.$(captionSelector);
    await caption.waitForDisplayed();
    assert.equal(await option.isSelected(),false);
    assert.equal(await caption.getText(),'Hidden 18+ giveaways from Games for Farm');
    await option.click();
    assert.equal(await browser.execute(()=>window.__uiTest.settings.gamesForFarmAdultNotificationsEnabled),false);
    await saveOrCloseSettings();
    assert.equal(await browser.execute(()=>window.__uiTest.settings.gamesForFarmAdultNotificationsEnabled),true);

    await browser.$('.header-button').click();
    await selectSettingsSection('application');
    await browser.$('button=Русский').click();
    await saveOrCloseSettings();
    assert.equal(await giveaway.$('strong').getText(),'Новая раздача 18+');
    assert.equal(await raffle.$('strong').getText(),'Новый розыгрыш 18+');
    assert.equal(await giveaway.$('small').getText(),'Steam · Games for Farm · Открыть список раздач');
    assert.equal(await action.getAttribute('title'),'Открыть список раздач');

    const report=process.env.GIVEAWAY_SCOUT_BROWSER_REPORT;
    if(report) await mkdir(report,{recursive:true});
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
    for(const [width,height] of [[1100,740],[760,600]]) {
      await browser.setWindowSize(width,height+chromeHeight);
      for(let attempt=0;attempt<3;attempt++) {
        const client=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
        if(client.width===width&&client.height===height) break;
        const outer=await browser.getWindowSize();
        await browser.setWindowSize(outer.width+width-client.width,outer.height+height-client.height);
      }
      assert.deepEqual(await browser.execute(()=>({width:innerWidth,height:innerHeight})),{width,height});
      await giveaway.waitForDisplayed();
      await raffle.waitForDisplayed();
      assert.equal(await browser.execute(()=>document.documentElement.scrollWidth>innerWidth),false);
      if(report) await browser.saveScreenshot(path.join(report,width+'x'+height+'-hidden-adult-history.png'));
      await browser.$('.header-button').click();
      await selectSettingsSection('notifications');
      const visibleOption=browser.$(optionSelector);
      const visibleCaption=browser.$(captionSelector);
      await visibleCaption.waitForDisplayed();
      await visibleOption.scrollIntoView({block:'center'});
      assert.equal(await visibleOption.isSelected(),true);
      assert.equal(await visibleCaption.getText(),'Скрытые раздачи 18+ от Games for Farm');
      if(report) await browser.saveScreenshot(path.join(report,width+'x'+height+'-hidden-adult-settings.png'));
      await browser.$('.settings-footer .dialog-actions .secondary-button').click();
      await browser.$('[role="dialog"]').waitForExist({reverse:true});
    }
    await action.click();
    await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.openedNotificationUrl)==='https://give.gamesforfarm.com/');
  } finally {
    await browser.setWindowSize(1100,900);
  }
});

test('FreeSteamKeys notifications show the source name and Steam store in history',async()=>{
  await browser.url(server.url+'?freeSteamKeys');
  await browser.$('.history-item:first-child').waitForDisplayed();
  assert.equal(await browser.$('.history-item strong').getText(),'One Gun Guy');
  assert.equal(await browser.$('.history-item small').getText(),'Steam · FreeSteamKeys · Giveaway');
  await browser.$('.header-button').click();
  await selectSettingsSection('application');
  await browser.$('button=Русский').click();
  await browser.$('.dialog-actions .primary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.equal(await browser.$('.history-item small').getText(),'Steam · FreeSteamKeys · Раздача');
});

test('historical records without a recognized source use the generic label',async()=>{
  await browser.url(server.url+'?legacySource');
  const row=browser.$('[data-notification-id="legacy-source"]');
  await row.waitForDisplayed();
  assert.equal(await row.$('strong').getText(),'Legacy giveaway');
  assert.equal(await row.$('small').getText(),'Steam · Unknown source · Giveaway');
});

test('GamerPower records retain provider attribution and the store in history',async()=>{
  await browser.url(server.url+'?gamerPower');
  const details=browser.$('[data-notification-id="gamerpower-1"] small');
  await details.waitForDisplayed();
  assert.equal(await details.getText(),'Steam · GamerPower · Giveaway');
});

test('Steam games on DLC pages keep a localized claim line and an independent store country',async()=>{
  await browser.url(server.url+'?steamPackage');
  const card=browser.$('[data-notification-id="steam-package"]');
  await card.waitForDisplayed();
  assert.equal(await card.$('strong').getText(),'Train Simulator Classic');
  assert.equal(await card.$('small:not(.history-claim-page)').getText(),'Steam · GamerPower · Giveaway');
  assert.equal(await card.$('.history-claim-page').getText(),'Claim on the page for The Holiday Express');
  assert.equal(await card.$('.history-expiry').getAttribute('datetime'),'2027-01-04T18:00:00Z');
  await browser.$('.header-button').click();
  await selectSettingsSection('sources');
  assert.equal(await browser.$('#source-enabled-steamDb').isSelected(),false);
  await browser.$('#steam-country').click();
  const option=browser.$('[role="option"][data-value="RU"]');
  await option.scrollIntoView({block:'center'});
  await option.click();
  assert.equal(await browser.$('#epic-games-country').getAttribute('data-value'),'');
  assert.equal((await startupSettings()).steamCountry,null);
  await selectSettingsSection('application');
  await browser.$('button=Русский').click();
  await saveOrCloseSettings();
  assert.equal((await startupSettings()).steamCountry,'RU');
  assert.equal((await startupSettings()).epicGamesCountry,null);
  assert.equal(await card.$('.history-claim-page').getText(),'Получить на странице The Holiday Express');
  await clickCardArea('[data-notification-id="steam-package"] .history-claim-page');
  await browser.waitUntil(()=>browser.execute(()=>window.__uiTest.calls.some(
    call=>call.command==='open_notification'&&call.args.notificationId==='steam-package')));
});

test('DLC history remains labeled when the filter is off, and changing it does not enable mobile offers',async()=>{
  await browser.url(server.url+'?gamerPower&dlc');
  const details=browser.$('[data-notification-id="gamerpower-1"] small');
  await details.waitForDisplayed();
  assert.equal(await browser.$('.history-claim-page').isExisting(),false);
  for(const enabled of [false,true]) {
    assert.equal(await details.getText(),'Steam · DLC · GamerPower · Giveaway');
    await browser.$('.header-button').click();
    await selectSettingsSection('notifications');
    const toggle=browser.$('#notifications-dlc');
    await toggle.scrollIntoView({block:'center'});
    assert.equal(await toggle.isSelected(),enabled);
    await toggle.click();
    assert.equal(await browser.$('#notifications-mobile-games').isSelected(),false);
    assert.equal(await browser.execute(()=>window.__uiTest.settings.dlcNotificationsEnabled),enabled);
    await saveOrCloseSettings();
    assert.equal(await browser.execute(()=>window.__uiTest.settings.dlcNotificationsEnabled),!enabled);
  }
  assert.equal(await details.getText(),'Steam · DLC · GamerPower · Giveaway');
});

test('history shows a supported origin without detector attribution and keeps unread markers beside titles',async()=>{
  await browser.url(server.url+'?merged');
  await browser.$('[data-notification-id="merged-1"]').waitForDisplayed();
  await browser.$('.header-button').moveTo();
  assert.equal(await browser.$('[data-notification-id="merged-1"] small').getText(),'Steam · Givee Club · Giveaway');
  assert.equal(await browser.$('input[type="search"]').isExisting(),false);
  assert.equal(await browser.$('.history-filters, .history-unread-filter, .history-filter-summary, .filter-reset').isExisting(),false);
  assert.equal(await browser.$('.history-card [role="combobox"], .history-card input').isExisting(),false);
  assert.equal(await browser.$$('.history-item').length,2);
  assert.equal(await browser.$('[data-notification-id="merged-1"] .history-item-title .unread-dot').isExisting(),true);
  assert.equal(await browser.$('[data-notification-id="merged-2"] .unread-dot').isExisting(),false);
  assert.equal(await browser.$('.history-item-actions .unread-dot').isExisting(),false);
  const marker=await browser.execute(()=>{
    const title=document.querySelector('[data-notification-id="merged-1"] .history-item-title');
    const dot=title.querySelector('.unread-dot').getBoundingClientRect(),text=title.querySelector('strong').getBoundingClientRect();
    const unread=getComputedStyle(document.querySelector('[data-notification-id="merged-1"]')),read=getComputedStyle(document.querySelector('[data-notification-id="merged-2"]'));
    return {dotRight:dot.right,titleLeft:text.left,gap:text.left-dot.right,dotTop:dot.top,dotBottom:dot.bottom,titleTop:text.top,titleBottom:text.bottom,
      unreadBackground:unread.backgroundColor,readBackground:read.backgroundColor,borders:['Top','Right','Bottom','Left'].map(side=>unread['border'+side+'Width'])};
  });
  assert.ok(marker.gap>=4&&marker.gap<=12,JSON.stringify(marker));
  assert.ok(marker.dotTop>=marker.titleTop&&marker.dotBottom<=marker.titleBottom,JSON.stringify(marker));
  assert.notEqual(marker.unreadBackground,marker.readBackground);
  assert.equal(new Set(marker.borders).size,1,'unread state uses no thicker left stripe');
  await browser.execute(()=>window.__uiTest.emit('history-changed'));
  await browser.waitUntil(async()=>await browser.$$('.history-item').length===2);
  await browser.refresh();
  await browser.$('[data-notification-id="merged-1"]').waitForDisplayed();
  assert.deepEqual(await browser.$$('.history-item strong').map(row=>row.getText()),['Приключение ONE','Different ONE']);
});

test('read controls remain independent while clicking dates and card padding opens exactly once',async()=>{
  await browser.url(server.url+'?merged&history');
  await browser.$('[data-notification-id="merged-1"]').waitForExist();
  await browser.$('[data-notification-id="merged-1"]').scrollIntoView({block:'center'});
  await browser.$('[data-notification-id="merged-1"] .mark-read-button').click();
  await browser.$('[data-notification-id="merged-1"] .unread-dot').waitForExist({reverse:true});
  assert.ok(await browser.$$('.history-item').length<=30,'only a visible history window is mounted');
  assert.equal(await browser.execute(()=>window.__uiTest.history.length),42);
  const calls=await browser.execute(()=>window.__uiTest.calls);
  assert.equal(calls.filter(call=>call.command==='mark_notification_read').length,1);
  assert.equal(calls.some(call=>call.command==='open_notification'),false);
  assert.equal(await browser.$('button button').isExisting(),false);
  await clickCardArea('[data-notification-id="merged-1"] time');
  await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='open_notification').length===1));
  await browser.$('[data-notification-id="merged-2"]').scrollIntoView({block:'center'});
  await clickCardArea('[data-notification-id="merged-2"]',true);
  await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='open_notification').length===2));
  assert.deepEqual(await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='open_notification').map(call=>call.args.notificationId)),['merged-1','merged-2']);
  await browser.$('.history-toolbar button').click();
  await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.history.every(item=>item.readAtUtc)));
  assert.equal(await browser.$('.history-toolbar > span').getText(),'Unread: 0');
  assert.ok(await browser.$$('.history-item').length<=30,'mark all keeps history virtualized');
  assert.equal(await browser.execute(()=>window.__uiTest.history.length),42);
  assert.equal(await browser.$('.unread-dot, .mark-read-button').isExisting(),false);
});

test('per-source status events update immediately and manual checks acknowledge already running sources',async()=>{
  await browser.execute(()=>{
    const state=window.__uiTest.monitor.sourceStates.find(state=>state.source==='freeSteamKeys');
    Object.assign(state,{phase:'checking',lastSuccessfulCheckUtc:'2026-11-07T08:00:00Z',nextCheckAtUtc:null});
    window.__uiTest.monitor.isChecking=true;window.__uiTest.emit('monitor-changed');
  });
  await browser.waitUntil(async()=>await browser.$('[data-source="freeSteamKeys"] .source-phase').getText()==='Checking');
  assert.equal(await browser.$('[data-source="freeSteamKeys"] time').isExisting(),false);
  assert.equal(await browser.$('.source-actions .primary-button').isEnabled(),true);
  await browser.$('.source-actions .primary-button').click();
  await browser.waitUntil(async()=>(await browser.$('.sources-card').getText()).includes('Sources started: 3. Already checking: 1.'));
  assert.equal(await browser.$('[data-source="giveeClub"] .source-phase').getText(),'Checking');
  assert.equal(await browser.$('[data-source="fanatical"] .source-phase').getText(),'Checking');
  assert.equal(await browser.$('[data-source="zeros"] .source-phase').getText(),'Disabled');
});

test('update notification remains visible through a failed dismissal and announces the next version',async()=>{
  await browser.url(server.url+'?update');
  await browser.$('.update-banner').waitForDisplayed();
  const close=browser.$('.update-banner-dismiss');
  assert.equal(await close.getAttribute('aria-label'),'Dismiss update notification');
  assert.equal(await close.getAttribute('title'),'Dismiss update notification');
  await browser.execute(()=>{window.__uiTest.pauseDismissUpdate=true;window.__uiTest.failDismissUpdate=1;});
  await close.click();
  await browser.waitUntil(async()=>await browser.execute(()=>typeof window.__uiTest.finishDismissUpdate==='function'));
  assert.equal(await close.isEnabled(),false);
  assert.match(await browser.$('.update-banner').getText(),/Dismissing update notification/);
  assert.equal(await browser.$('.update-banner-action').isEnabled(),false);
  await browser.execute(()=>window.__uiTest.finishDismissUpdate());
  await browser.waitUntil(async()=>await browser.$('.update-banner [role="alert"]').isDisplayed());
  assert.match(await browser.$('.update-banner [role="alert"]').getText(),/could not be dismissed/);
  assert.equal(await close.isEnabled(),true);
  assert.equal(await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='dismiss_update').length),1);
  await browser.execute(()=>{window.__uiTest.pauseDismissUpdate=false;});
  await close.click();
  await browser.$('.update-banner').waitForExist({reverse:true});
  await browser.$('.header-button').click();await selectSettingsSection('updatesData');
  assert.match(await browser.$('.update-candidate').getText(),/2\.0\.0/);
  await browser.$('.update-notes p').waitForDisplayed();
  assert.equal(await browser.$('.update-notes p').getText(),'Fixture update');
  await browser.$('.app-updates .secondary-button').click();
  await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='check_for_updates')));
  assert.equal(await browser.$('.update-banner').isExisting(),false,'checking the same version keeps the notification dismissed');
  await browser.execute(()=>{window.__uiTest.nextUpdateCandidate={token:'next-update',version:'2.1.0',notes:'Next release notes'};});
  await browser.$('.app-updates .secondary-button').waitForEnabled();
  await browser.$('.app-updates .secondary-button').click();
  await browser.$('.settings-footer .dialog-actions .secondary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.$('.update-banner').waitForDisplayed();
  assert.match(await browser.$('.update-banner').getText(),/2\.1\.0/);
  const dismissals=await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='dismiss_update'));
  assert.deepEqual(dismissals.map(call=>call.args),[{token:'fixture-update'},{token:'fixture-update'}]);
});

test('a persisted dismissal hides only the banner and keeps update details in Settings',async()=>{
  await browser.url(server.url+'?update&dismissedUpdate');
  await browser.$('.header-button').waitForEnabled();
  assert.equal(await browser.$('.update-banner').isExisting(),false);
  await browser.$('.header-button').click();await selectSettingsSection('updatesData');
  assert.match(await browser.$('.update-candidate').getText(),/2\.0\.0/);
  await browser.$('.update-notes p').waitForDisplayed();
  assert.equal(await browser.$('.update-notes p').getText(),'Fixture update');
  assert.equal(await browser.$('.update-candidate .primary-button').isEnabled(),true);
});

test('update confirmation keeps focus inside the dialog and confirms only the selected version',async()=>{
  await browser.url(server.url+'?update');
  await browser.$('.header-button').waitForEnabled();
  await browser.$('.header-button').click();
  await selectSettingsSection('updatesData');
  const settingsInstall='.update-candidate .primary-button';
  const dialog=browser.$('dialog.update-confirmation[open]');
  const cancel=browser.$('[data-update-install-cancel]');
  const install=browser.$('[data-update-install-confirm]');
  await browser.$(settingsInstall).click();
  await dialog.waitForDisplayed();
  assert.equal(await browser.execute(()=>document.activeElement.matches('[data-update-install-cancel]')),true);
  await browser.keys('Tab');
  assert.equal(await browser.execute(()=>document.activeElement.matches('[data-update-install-confirm]')),true);
  await browser.keys('Escape');
  await dialog.waitForExist({reverse:true});
  assert.equal(await browser.$('.settings-dialog-scrollable').isDisplayed(),true,'Escape closes only the confirmation');
  assert.equal(await browser.execute(selector=>document.activeElement.matches(selector),settingsInstall),true);
  assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='install_update')),false);
  await browser.$('.settings-footer .dialog-actions .secondary-button').click();
  await browser.$('.settings-dialog-scrollable').waitForExist({reverse:true});

  const bannerInstall=browser.$('.update-banner-action');
  await bannerInstall.click();
  await dialog.waitForDisplayed();
  assert.match(await dialog.getText(),/version 2\.0\.0/);
  await browser.execute(()=>{window.__uiTest.update.candidate={token:'new-update',version:'2.1.0',notes:'New release'};});
  await install.waitForEnabled({reverse:true});
  assert.match(await dialog.getText(),/version 2\.0\.0/,'the dialog still refers to the selected release');
  await cancel.click();
  await dialog.waitForExist({reverse:true});
  assert.equal(await browser.execute(()=>document.activeElement.matches('.update-banner-action')),true);
  assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='install_update')),false);

  await bannerInstall.click();
  await dialog.waitForDisplayed();
  assert.match(await dialog.getText(),/version 2\.1\.0/);
  await install.click();
  await dialog.waitForExist({reverse:true});
  const requests=await browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='install_update'));
  assert.deepEqual(requests.map(call=>call.args),[{token:'new-update',confirmed:true}]);
});

test('automatic update checks use the saved draft and manual check/install remain available when disabled',async()=>{
  for(const language of ['en','ru']) {
    await browser.url(server.url+'?update');
    await browser.$('.header-button').waitForEnabled();
    if(language==='ru') {
      await browser.$('.header-button').click();await selectSettingsSection('application');await browser.$('button=Русский').click();
      await browser.$('.dialog-actions .primary-button').click();await browser.$('[role="dialog"]').waitForExist({reverse:true});
    }
    await browser.$('.header-button').click();await selectSettingsSection('updatesData');
    const toggle=browser.$('#automatic-update-checks');
    assert.equal(await toggle.isSelected(),true);
    assert.match(await toggle.parentElement().getText(),language==='ru'?/Автоматически проверять обновления/:/Automatically check for updates/);
    assert.match(await toggle.parentElement().getText(),language==='ru'?/При запуске приложения и раз в сутки/:/At application startup and once a day/);
    await toggle.click();
    assert.equal(await browser.execute(()=>window.__uiTest.settings.automaticUpdateChecks),true,'editing the draft does not save immediately');
    await browser.$('.settings-footer .dialog-actions .secondary-button').click();
    await browser.$('.settings-close-actions .secondary-button:last-child').click();
    await browser.$('[role="dialog"]').waitForExist({reverse:true});
    await browser.$('.header-button').click();await selectSettingsSection('updatesData');
    assert.equal(await toggle.isSelected(),true,'discard restores the saved preference');
    await toggle.click();await browser.$('.dialog-actions .primary-button').click();
    await browser.$('[role="dialog"]').waitForExist({reverse:true});
    await browser.$('.header-button').click();await selectSettingsSection('updatesData');
    assert.equal(await toggle.isSelected(),false);
    assert.equal(await browser.execute(()=>window.__uiTest.settings.automaticUpdateChecks),false);
    await browser.$('.app-updates .secondary-button').click();
    await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='check_for_updates')));
    await browser.$('.update-candidate .primary-button').waitForEnabled();
    assert.equal(await browser.$('.update-candidate .primary-button').isEnabled(),true);
    await browser.$('.settings-footer .dialog-actions .secondary-button').click();await browser.$('[role="dialog"]').waitForExist({reverse:true});
    assert.equal(await browser.$('.update-banner-dismiss').getAttribute('aria-label'),language==='ru'?'Скрыть уведомление':'Dismiss update notification');
    await browser.$('.update-banner-action').click();
    const confirmation=browser.$('dialog.update-confirmation[open]');
    await confirmation.waitForDisplayed();
    assert.match(await confirmation.getText(),language==='ru'?/Скачать и установить версию 2\.0\.0/:/Download and install version 2\.0\.0/);
    await browser.$('[data-update-install-confirm]').click();
    await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='install_update')));
    await browser.waitUntil(async()=>!(await browser.$('.update-banner-dismiss').isEnabled()));
    assert.equal(await browser.$('.update-banner').isDisplayed(),true);
    await browser.execute(()=>{window.__uiTest.update.phase='installing';});
    await browser.waitUntil(async()=>(await browser.$('.update-banner').getText()).includes(language==='ru'?'Устанавливаем обновление':'Installing update'));
    assert.equal(await browser.$('.update-banner-dismiss').isEnabled(),false);
    assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='dismiss_update')),false);
  }
});

test('minimum and original window sizes keep all source/history controls reachable with an update in both languages',async()=>{
  try {
    await browser.url(server.url+'?history&update');
    await browser.$('.history-item:first-child').waitForDisplayed();
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
    for(const language of ['en','ru']) {
      if(language==='ru') {
        await browser.$('.header-button').click();await selectSettingsSection('application');await browser.$('button=Русский').click();
        await browser.$('.dialog-actions .primary-button').click();await browser.$('[role="dialog"]').waitForExist({reverse:true});
      }
      for(const [width,height] of [[1100,740],[960,600],[760,600]]) {
        await browser.setWindowSize(width,height+chromeHeight);
        const geometry=await browser.execute(()=>{
          const selectors=['.update-banner','.status-panel','.source-actions','.history-toolbar','.update-banner-action','.update-banner-dismiss'];
          const rects=selectors.map(selector=>{const rect=document.querySelector(selector).getBoundingClientRect();return{selector,top:rect.top,bottom:rect.bottom,left:rect.left,right:rect.right};});
          const sourceList=document.querySelector('.source-list');sourceList.scrollTop=sourceList.scrollHeight;
          const lastSource=sourceList.lastElementChild.querySelector('.source-row').getBoundingClientRect();
          const sourceBounds=sourceList.getBoundingClientRect();
          return{width:innerWidth,height:innerHeight,scroll:document.documentElement.scrollHeight>innerHeight,rects,lastSource:{top:lastSource.top,bottom:lastSource.bottom},sourceTop:sourceBounds.top,sourceBottom:sourceBounds.bottom,sourceOverflow:sourceList.scrollWidth>sourceList.clientWidth,historyHeight:document.querySelector('.history-list').clientHeight};
        });
        assert.equal(geometry.scroll,false,JSON.stringify(geometry));
        assert.ok(geometry.rects.every(rect=>rect.top>=0&&rect.bottom<=geometry.height&&rect.left>=0&&rect.right<=geometry.width),JSON.stringify(geometry));
        assert.ok(geometry.rects[0].bottom<=geometry.rects[1].top,JSON.stringify(geometry));
        assert.ok(geometry.rects[4].right<=geometry.rects[5].left,JSON.stringify(geometry));
        assert.ok(geometry.rects[5].right-geometry.rects[5].left<=40,JSON.stringify(geometry));
        assert.ok(geometry.lastSource.top>=geometry.sourceTop-1&&geometry.lastSource.bottom<=geometry.sourceBottom+1,JSON.stringify(geometry));
        assert.equal(geometry.sourceOverflow,false,JSON.stringify(geometry));
        assert.ok(geometry.historyHeight>=80,JSON.stringify(geometry));
        assert.equal(await browser.$('.source-actions .primary-button').isDisplayed(),true);
        assert.equal(await browser.$('.sources-card .test-notification-button').isExisting(),false);
        if(process.env.GIVEAWAY_SCOUT_BROWSER_REPORT) {
          await mkdir(process.env.GIVEAWAY_SCOUT_BROWSER_REPORT,{recursive:true});
          await browser.saveScreenshot(path.join(process.env.GIVEAWAY_SCOUT_BROWSER_REPORT,language+'-'+width+'x'+height+'-update-banner.png'));
          await browser.$('.header-button').click();
          if(width===760) {
            await browser.$('[data-source-setting="gamerPower"]').scrollIntoView({block:'end'});
            await browser.saveScreenshot(path.join(process.env.GIVEAWAY_SCOUT_BROWSER_REPORT,language+'-'+width+'x'+height+'-source-settings.png'));
          }
          await selectSettingsSection('updatesData');
          await browser.saveScreenshot(path.join(process.env.GIVEAWAY_SCOUT_BROWSER_REPORT,language+'-'+width+'x'+height+'-updates-settings.png'));
          await browser.$('.settings-footer .dialog-actions .secondary-button').click();await browser.$('[role="dialog"]').waitForExist({reverse:true});
        }
      }
    }
  } finally {await browser.setWindowSize(1100,900);}
});


test('history cleanup remains available while source HTTP requests are in flight',async()=>{
  await browser.url(server.url+'?history');
  await browser.$('.history-item:first-child').waitForDisplayed();
  await browser.execute(()=>{
    const monitor=window.__uiTest.monitor;monitor.isChecking=true;
    monitor.sourceStates.find(source=>source.source==='giveeClub').phase='checking';
    window.confirm=()=>true;window.__uiTest.emit('monitor-changed');
  });
  await browser.$('.header-button').click();
  await selectSettingsSection('updatesData');
  await browser.$('.danger-button').scrollIntoView({block:'center'});
  assert.equal(await browser.$('.danger-button').isEnabled(),true);
  assert.equal(await browser.$('#clear-data-busy-hint').isExisting(),false);
  await browser.$('.danger-button').click();
  await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='clear_giveaway_data')));
  assert.equal(await browser.execute(()=>window.__uiTest.history.length),0);
});

test('large history loads fixed pages only on demand and virtual scrolling visits every variable-height record',async()=>{
  await browser.url(server.url+'?largeHistory');
  await browser.$('[data-notification-id="0"]').waitForDisplayed();
  await browser.waitUntil(async()=>await browser.$('.history-list').getAttribute('aria-busy')==='false');
  assert.equal(await browser.$('.history-toolbar > span').getText(),'Unread: 180','the counter includes unloaded pages');
  const initial=await browser.execute(()=>window.__uiTest.historyPageResponses);
  assert.deepEqual(initial.map(page=>({cursor:page.cursor,count:page.count})),[{cursor:null,count:50}],'startup reads only one first page after subscribing');
  const idleRequests=await browser.execute(()=>window.__uiTest.historyPageRequests.length);
  await browser.execute(()=>window.__uiTest.emit('monitor-changed'));
  await browser.pause(3500);
  assert.equal(await browser.execute(()=>window.__uiTest.historyPageRequests.length),idleRequests,'neither timer polling nor monitor events reload history');
  const walked=await walkHistory(browser,'239');
  assert.deepEqual(walked.seen,Array.from({length:240},(_,index)=>String(index)),'scrolling has no skipped or repeated records');
  assert.ok(walked.heights.length>=2,'long titles create genuinely different measured heights');
  const pages=await browser.execute(()=>[...new Map(window.__uiTest.historyPageResponses.map(page=>[page.cursor,page])).values()]);
  assert.deepEqual(pages.map(page=>page.count),[50,50,50,50,40]);
  assert.deepEqual(pages.flatMap(page=>page.ids),Array.from({length:240},(_,index)=>String(index)));
  assert.equal(new Set(pages.slice(1).map(page=>page.cursor)).size,4,'each continuation uses a distinct opaque cursor');
  await scrollHistory(browser,-walked.last.scrollHeight);
  await browser.$('[data-notification-id="0"]').waitForDisplayed();
},{timeout:120_000});

test('new notifications preserve the old history anchor and read controls affect unloaded records',async()=>{
  // An event arriving after SQLite's first snapshot but before its IPC reply
  // must schedule a fresh page instead of committing only the stale snapshot.
  await browser.url(server.url+'?largeHistory&pauseHistory');
  await browser.waitUntil(async()=>await browser.execute(()=>typeof window.__uiTest.finishHistoryPage==='function'));
  await browser.execute(()=>{
    window.__uiTest.history.unshift({id:'initial-race-arrival',source:'giveeClub',store:'steam',kind:'giveaway',title:'Arrived while the first history reply was pending',url:'https://givee.club/event/initial-race-arrival',receivedAtUtc:'2026-11-15T11:00:00Z',readAtUtc:null});
    window.__uiTest.emit('history-changed');
  });
  await browser.execute(()=>window.__uiTest.finishHistoryPage());
  await browser.$('[data-notification-id="initial-race-arrival"]').waitForDisplayed();
  await browser.waitUntil(async()=>await browser.execute(()=>document.querySelector('.history-list')?.getAttribute('aria-busy')==='false'));
  assert.equal(await browser.$('.history-list').getAttribute('data-history-first-id'),'initial-race-arrival');
  assert.ok(await browser.execute(()=>window.__uiTest.historyPageRequests.length)>=2,'the pending initial snapshot is resynchronized after its event');
  await browser.url(server.url+'?largeHistory');
  await browser.$('[data-notification-id="0"]').waitForDisplayed();
  for(let step=0;step<120;step++) {
    const view=await historyViewport(browser);
    if(view.visible.some(row=>Number(row.id)>=110))break;
    await scrollHistory(browser,view.height*0.7);
  }
  const before=await historyViewport(browser),anchor=historyAnchor(before);
  assert.ok(Number(anchor.id)>=100,'the reader is on an older page');
  await browser.execute(()=>{
    window.__uiTest.history.unshift({id:'new-arrival',source:'giveeClub',store:'steam',kind:'giveaway',title:'New arrival while reading older history',url:'https://givee.club/event/new-arrival',receivedAtUtc:'2026-11-15T12:00:00Z',readAtUtc:null});
    window.__uiTest.emit('history-changed');
  });
  await browser.waitUntil(async()=>await browser.execute(()=>{
    const list=document.querySelector('.history-list');
    return list?.getAttribute('aria-busy')==='false'&&list.dataset.historyFirstId==='new-arrival';
  }),{timeoutMsg:'all loaded history pages are committed after an arrival'});
  await browser.waitUntil(async()=>{
    const view=await historyViewport(browser),row=view.visible.find(row=>row.id===anchor.id);
    return row&&Math.abs(row.top-anchor.top)<=2;
  },{timeoutMsg:'a new first page preserves the visible record and its position'});
  assert.equal(await browser.$('.history-toolbar > span').getText(),'Unread: 181');
  const unread=await browser.execute(()=>{
    const list=document.querySelector('.history-list').getBoundingClientRect();
    return [...document.querySelectorAll('.history-item.unread')].find(row=>{const rect=row.getBoundingClientRect();return rect.top>=list.top&&rect.bottom<=list.bottom;})?.dataset.notificationId;
  });
  assert.ok(unread,'an unread older record is visible');
  await browser.$(`[data-notification-id="${unread}"] .mark-read-button`).click();
  await browser.$(`[data-notification-id="${unread}"] .mark-read-button`).waitForExist({reverse:true});
  await browser.waitUntil(async()=>await browser.$('.history-toolbar > span').getText()==='Unread: 180');
  assert.equal(await browser.execute(()=>window.__uiTest.calls.some(call=>call.command==='open_notification')),false);
  await browser.$('.history-toolbar button').click();
  await browser.waitUntil(async()=>await browser.$('.history-toolbar > span').getText()==='Unread: 0');
  assert.equal(await browser.execute(()=>window.__uiTest.history.filter(item=>!item.readAtUtc).length),0,'mark all also updates never-mounted records');
  await scrollHistory(browser,-(await historyViewport(browser)).scrollHeight);
  await browser.$('[data-notification-id="new-arrival"]').waitForDisplayed();
  assert.equal(await browser.$('[data-notification-id="new-arrival"] .unread-dot').isExisting(),false);
  assert.equal(await browser.execute(()=>window.__uiTest.history.length),241);
},{timeout:120_000});

test('history page failures offer retry, retain loaded rows and clearing discards all pages',async()=>{
  await browser.url(server.url+'?largeHistory&historyError');
  await browser.$('.history-retry').waitForDisplayed();
  assert.equal(await browser.$('.history-item').isExisting(),false);
  await browser.execute(()=>{window.__uiTest.failHistoryPages=0;});
  await browser.$('.history-retry').click();
  await browser.$('[data-notification-id="0"]').waitForDisplayed();
  await browser.execute(()=>{window.__uiTest.failHistoryPages=1;window.__uiTest.historyFailureCursor='next';});
  for(let step=0;step<100;step++) {
    if(await browser.$('.history-load-more-retry').isDisplayed())break;
    const view=await historyViewport(browser);await scrollHistory(browser,view.height*0.75);
  }
  await browser.$('.history-load-more-retry').waitForDisplayed();
  assert.ok((await historyViewport(browser)).mounted.length>0,'a continuation failure keeps the loaded page');
  const failedCursor=await browser.execute(()=>window.__uiTest.historyPageRequests.at(-1));
  const requestCount=await browser.execute(()=>window.__uiTest.historyPageRequests.length);
  assert.ok(failedCursor,'a next-page failure retains its cursor');
  await browser.$('.history-load-more-retry').click();
  await browser.waitUntil(async()=>await browser.execute(cursor=>window.__uiTest.historyPageResponses.some(page=>page.cursor===cursor),failedCursor));
  assert.equal(await browser.execute(index=>window.__uiTest.historyPageRequests[index],requestCount),failedCursor,'retry first repeats the failed page before any further prefetch');
  assert.equal(await browser.$('.history-load-more-retry').isExisting(),false);
  await browser.execute(()=>{window.confirm=()=>true;});
  await browser.$('.header-button').click();await selectSettingsSection('updatesData');
  await browser.$('.danger-button').scrollIntoView({block:'center'});await browser.$('.danger-button').click();
  await browser.waitUntil(async()=>await browser.execute(()=>window.__uiTest.history.length)===0);
  await browser.$('.settings-footer .dialog-actions .secondary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
  await browser.waitUntil(async()=>await browser.$$('.history-item').length===0);
  assert.equal(await browser.$('.history-toolbar > span').getText(),'Unread: 0');
  assert.equal(await browser.$('.history-load-more-retry').isExisting(),false);
},{timeout:120_000});

test('history focus is hidden for pointer scrolling and visible for keyboard navigation',async()=>{
  await browser.url(server.url+'?history');
  await browser.$('.history-item[aria-posinset="1"] .history-open').waitForDisplayed();
  assert.equal(await browser.$('.history-list').getAttribute('tabindex'),'-1');
  const outline=(selector,pseudo)=>browser.execute(({selector,pseudo})=>{
    const element=document.querySelector(selector);
    const style=getComputedStyle(element,pseudo);
    return {
      focused:document.activeElement===element,
      visible:element.matches(':focus-visible'),
      style:style.outlineStyle,
      width:style.outlineWidth,
      color:style.outlineColor,
    };
  },{selector,pseudo});
  const point=await browser.execute(()=>{
    const list=document.querySelector('.history-list');
    const bounds=list.getBoundingClientRect();
    return {x:Math.round(bounds.left+list.clientWidth-4),y:Math.round(bounds.top+list.clientHeight/2)};
  });
  await browser.performActions([{type:'pointer',id:'history-focus-pointer',parameters:{pointerType:'mouse'},actions:[
    {type:'pointerMove',duration:0,origin:'viewport',...point},
    {type:'pointerDown',button:0},{type:'pointerUp',button:0},
  ]}]);
  await browser.releaseActions();
  assert.equal((await outline('.history-list')).focused,true,'clicking the list gutter focuses the scroll container');
  assert.equal((await outline('.history-list')).style,'none');
  await scrollHistory(browser,160);
  await browser.waitUntil(async()=>(await historyViewport(browser)).top>0);
  assert.equal((await outline('.history-list')).style,'none','wheel scrolling shows no list outline');

  await browser.keys('Tab');
  await browser.execute(()=>document.querySelector('.history-list').focus());
  const keyboardOutline={focused:true,visible:true,style:'solid',width:'2px',color:'rgb(120, 137, 219)'};
  assert.deepEqual(await outline('.history-list'),keyboardOutline);
  await browser.keys('Tab');
  assert.deepEqual(await outline('.history-open:focus','::after'),keyboardOutline,'the card shows the ring');
  await browser.keys('Tab');
  assert.deepEqual(await outline('.mark-read-button:focus'),keyboardOutline,'the read action shows its own ring');
});

test('keyboard focus crosses virtual rows and long history remains readable after Russian resize',async()=>{
  try {
    await browser.url(server.url+'?largeHistory');
    await browser.$('[data-notification-id="0"]').waitForDisplayed();
    await browser.execute(()=>document.querySelector('[data-notification-id="0"] .history-open').focus());
    let previous=0;
    for(let step=0;step<100;step++) {
      const previousAction=await browser.execute(()=>document.activeElement?.closest('.history-item')?.dataset.notificationId+'|'+document.activeElement?.className);
      await browser.keys('Tab');
      await browser.waitUntil(async()=>await browser.execute(()=>document.activeElement?.closest('.history-item')?.dataset.notificationId+'|'+document.activeElement?.className)!==previousAction,{timeoutMsg:'Tab advances after virtual row mounting'});
      const focused=await browser.execute(()=>{
        const element=document.activeElement,row=element?.closest('.history-item');
        return row?{id:Number(row.dataset.notificationId),type:element.className}:null;
      });
      assert.ok(focused,'Tab stays in logical history order at an unmounted boundary');
      assert.ok(focused.id>=previous&&focused.id<=previous+1,JSON.stringify({previous,focused}));
      previous=focused.id;
      assert.ok((await browser.$$('.history-item')).length<=31,'focused rows do not grow the virtual DOM');
    }
    assert.ok(previous>=50,'keyboard navigation crossed a page boundary');
    await browser.keys(['Shift','Tab']);
    assert.ok(await browser.execute(()=>!!document.activeElement.closest('.history-item')),'reverse Tab keeps a valid virtual row focus');
    await browser.$('.header-button').click();await selectSettingsSection('application');await browser.$('button=Русский').click();
    await browser.$('.dialog-actions .primary-button').click();await browser.$('[role="dialog"]').waitForExist({reverse:true});
    const chromeHeight=await browser.execute(()=>outerHeight-innerHeight);
    for(const [width,height] of [[760,600],[1100,740]]) {
      await browser.setWindowSize(width,height+chromeHeight);
      await browser.waitUntil(async()=>await browser.execute(()=>document.documentElement.scrollWidth<=innerWidth));
      const layout=await browser.execute(()=>{
        const list=document.querySelector('.history-list').getBoundingClientRect();
        return {overflow:document.documentElement.scrollWidth>innerWidth,rows:[...document.querySelectorAll('.history-item')].map(row=>{const rect=row.getBoundingClientRect();return {left:rect.left,right:rect.right};}),left:list.left,right:list.right};
      });
      assert.equal(layout.overflow,false,JSON.stringify(layout));
      assert.ok(layout.rows.every(row=>row.left>=layout.left-1&&row.right<=layout.right+1),JSON.stringify(layout));
      assert.match(await browser.$('.history-toolbar > span').getText(),/Непрочитанных:/);
    }
  } finally {await browser.setWindowSize(1100,900);}
},{timeout:120_000});

test('restore defaults repairs invalid drafts, supports retry and applies only on save',async()=>{
  await browser.url(server.url+'?history&customSettings&epicRegion=US');
  await browser.$('.header-button').waitForEnabled();
  const before=await browser.execute(()=>({settings:window.__uiTest.settings,history:window.__uiTest.history}));
  const reset=()=>browser.$('[data-testid="restore-default-settings"]');
  const resetError=()=>browser.$('[data-testid="restore-default-settings-error"]');
  const save=()=>browser.$('.settings-footer .dialog-actions .primary-button');
  const cancel=()=>browser.$('.settings-footer .dialog-actions .secondary-button');
  const currentSettings=()=>browser.execute(()=>window.__uiTest.settings);
  const writes=()=>browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='update_settings'));

  await browser.$('.header-button').click();
  await selectSettingsSection('network');
  await browser.$('#http-timeout').setValue('1');
  await browser.$('.settings-validation-link').waitForDisplayed();
  assert.equal(await save().isEnabled(),false);
  await browser.execute(()=>{
    window.__uiTest.pauseDefaultSettings=true;
    window.__uiTest.failDefaultSettings=true;
  });
  await reset().click();
  try {
    await browser.waitUntil(async()=>await browser.execute(()=>typeof window.__uiTest.finishDefaultSettings==='function'));
    await reset().waitForEnabled({reverse:true});
    assert.equal(await cancel().isEnabled(),false);
    assert.equal(await save().isEnabled(),false);
    assert.equal(await browser.$('.settings-dialog').getAttribute('aria-busy'),'true');
    assert.equal(await browser.$('.settings-content[inert]').isExisting(),true);
  } finally {
    await browser.execute(()=>{
      window.__uiTest.pauseDefaultSettings=false;
      window.__uiTest.finishDefaultSettings?.();
    });
  }
  await resetError().waitForDisplayed();
  assert.equal(await resetError().getText(),'Could not load default settings. Try again.');
  assert.equal(await browser.$('#http-timeout').getValue(),'1');
  assert.deepEqual(await currentSettings(),before.settings);
  assert.deepEqual(await writes(),[]);

  await reset().click();
  await browser.waitUntil(async()=>await browser.$('#http-timeout').getValue()==='30' && await save().isEnabled());
  assert.equal(await browser.$('#http-retries').getValue(),'2');
  assert.equal(await resetError().isExisting(),false);
  assert.equal(await browser.$('.settings-validation-link').isExisting(),false);
  assert.equal(await browser.$('.settings-draft-status').getText(),'You have unsaved changes');
  await selectSettingsSection('sources');
  assert.equal(await browser.$('#source-enabled-zeros').isSelected(),true);
  for(const source of ['gamerPower','steamDb','epicGamesStore','fanatical']) {
    assert.equal(await browser.$('#source-enabled-'+source).isSelected(),true);
  }
  assert.equal(await browser.$('#epic-games-country').getAttribute('data-value'),'DE');
  assert.equal(await browser.$('#steam-country').getAttribute('data-value'),'RU');
  for(const source of sourceIds) assert.equal(await browser.$(`#check-interval-${source}`).getValue(),'60');
  await selectSettingsSection('diagnostics');
  for(const key of ['error','warn','info','debug']) assert.equal(await browser.$('#log-level-'+key).isSelected(),true);
  assert.equal(await browser.$('#log-file-size').getValue(),'5');
  assert.equal(await browser.$('#log-file-count').getValue(),'3');
  assert.equal(await browser.$('[data-testid="default-log-directory"]').isEnabled(),false);
  assert.deepEqual(await currentSettings(),before.settings);
  assert.deepEqual(await writes(),[]);

  await cancel().click();
  await browser.$('button=Discard changes').click();
  await browser.$('.settings-dialog').waitForExist({reverse:true});
  assert.deepEqual(await currentSettings(),before.settings);
  assert.deepEqual(await writes(),[]);

  await browser.$('.header-button').click();
  await reset().click();
  await save().waitForEnabled();
  await save().click();
  await browser.$('.settings-dialog').waitForExist({reverse:true});
  const expected={
    ...before.settings,
    sourceCheckIntervals:Object.fromEntries(sourceIds.map(source=>[source,60])),
    sourceDisplayOrder:[],
    httpTimeoutSeconds:30,httpRetryCount:2,zerosEnabled:true,gamerPowerEnabled:true,steamDbEnabled:true,fanaticalEnabled:true,
    epicGamesCountry:'DE',epicGamesStoreEnabled:true,
    startAtLogin:false,startInTray:false,automaticUpdateChecks:true,gamesForFarmAdultNotificationsEnabled:true,
    mobileGamesNotificationsEnabled:false,dlcNotificationsEnabled:false,dateFormat:'mdy',timeFormat:'h12',
    languageCode:await browser.execute(()=>navigator.language.toLowerCase().startsWith('ru')?'ru':'en'),
    logLevels:{error:true,warn:true,info:true,debug:true},
    logMaxFileSizeMb:5,logFileCount:3,logDirectory:null,
  };
  const saved=await writes();
  assert.equal(saved.length,1);
  assert.deepEqual(saved[0].args.settings,expected);
  assert.deepEqual(await currentSettings(),expected);
  assert.deepEqual(await browser.execute(()=>window.__uiTest.history),before.history);

  await browser.$('.header-button').click();
  const defaultsReads=()=>browser.execute(()=>window.__uiTest.calls.filter(call=>call.command==='get_default_settings').length);
  const priorReads=await defaultsReads();
  await reset().click();
  await browser.waitUntil(async()=>await defaultsReads()===priorReads+1 && await reset().isEnabled());
  assert.equal(await save().isEnabled(),false);
  await cancel().click();
  await browser.$('.settings-dialog').waitForExist({reverse:true});
  assert.equal((await writes()).length,1);
},{timeout:90_000});

test('restore defaults uses the system region only when the Epic country has not been saved',async()=>{
  for(const epicRegion of [null,'US']) {
    await browser.url(server.url+(epicRegion?'?epicRegion='+epicRegion:''));
    await browser.$('.header-button').click();
    const reset=browser.$('[data-testid="restore-default-settings"]');
    await reset.click();
    await reset.waitForEnabled();
    await selectSettingsSection('sources');
    assert.equal(await browser.$('#source-enabled-epicGamesStore').isSelected(),epicRegion!==null);
    assert.equal(await browser.$('#epic-games-country').getAttribute('data-value'),epicRegion??'');
    assert.equal((await startupSettings()).epicGamesCountry,null,'restoring defaults still changes only the draft');
    await saveOrCloseSettings();
    const {epicGamesCountry,epicGamesStoreEnabled}=await startupSettings();
    assert.deepEqual({epicGamesCountry,epicGamesStoreEnabled},{
      epicGamesCountry:epicRegion,epicGamesStoreEnabled:epicRegion!==null,
    });
  }
});
