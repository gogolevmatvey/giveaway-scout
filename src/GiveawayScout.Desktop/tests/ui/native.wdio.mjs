import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { before, after, afterEach, test } from 'node:test';
import { promisify } from 'node:util';
import { repository } from '../../scripts/windows-ui-toolchain.mjs';
import { createProfile, launchApp, readEvents, setScenario, waitUntil, preserveProfile, verifiedArtifact, armAttentionRace } from './native-app.mjs';
import { historyViewport, settledHistoryViewport, scrollHistory, walkHistory, historyAnchor } from './history-ui.mjs';

const report = process.env.GIVEAWAY_SCOUT_UI_REPORT;
const defaultCheckSources = ['freeSteamKeys','giveeClub','gamesForFarm','zeros','gamerPower','steamDb','fanatical'];
const dotnet = process.env.GIVEAWAY_SCOUT_DOTNET ?? path.join(process.env.ProgramFiles,'dotnet/dotnet.exe');
if(!report) throw new Error('Run pnpm test:ui:native, not the test file directly');
let root;
let app;
const snapshot = (target = app) => target.browser.execute(() => window.__TAURI_INTERNALS__.invoke('get_storage_snapshot'));
const loggingSnapshot = target => target.browser.execute(() => window.__TAURI_INTERNALS__.invoke('get_logging_state'));
const normalPath = value => path.normalize(value.replace(/^\\\\\?\\/,'')).replace(/[\\/]+$/,'').toLowerCase();
const samePath = (actual, expected) => assert.equal(normalPath(actual),normalPath(expected));
const logNames = async directory => (await fs.readdir(directory)).filter(name => /^Giveaway Scout(?:\.\d+)?\.log$/.test(name)).sort();
async function flaui(target, profileRoot, evidence, mode, action, trigger) {
  const dll=path.join(repository,'tests/GiveawayScout.WindowsUi/bin/Debug/net10.0-windows/GiveawayScout.WindowsUi.dll');
  const child=spawn(dotnet,[dll,mode,String(target.child.pid),action,profileRoot],{stdio:['ignore','pipe','pipe'],windowsHide:true,timeout:25_000});
  let output='';child.stdout.on('data',chunk=>output+=chunk);child.stderr.on('data',chunk=>output+=chunk);
  const exited=once(child,'exit');
  // Register rejection handling immediately while waiting for the ready signal.
  exited.catch(()=>{});
  try {
    if(trigger) {
      await waitUntil(()=>{
        if(child.exitCode!==null) throw new Error(output);
        return output.includes('READY:');
      },'FlaUI observes Explorer before opening the owned folder',15_000);
      await trigger();
    }
    const [code]=await exited;
    assert.equal(code,0,output);
  } finally {
    await fs.appendFile(path.join(evidence,'flaui-logging.txt'),output);
    if(child.exitCode===null && child.signalCode===null) {child.kill();await exited.catch(()=>{});}
  }
}
async function openDiagnostics(browser) {
  await browser.$('.header-button').click();
  await selectSettingsSection(browser,'diagnostics');
  await browser.$('.logging-settings').scrollIntoView({block:'center'});
  await openTechnicalDetails(browser);
}
async function captureLoggingFailure(target, evidence) {
  await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
  const logging=await loggingSnapshot(target).catch(error=>({error:error.message}));
  await fs.writeFile(path.join(evidence,'failure-logging.json'),JSON.stringify(logging,null,2)+'\n');
}
async function selectSettingsSection(browser, section) {
  const tab=browser.$(`[data-settings-section="${section}"]`);
  await tab.waitForEnabled();
  if(await tab.getAttribute('aria-selected')!=='true') await tab.click();
  await waitUntil(async()=>await tab.getAttribute('aria-selected')==='true','settings section '+section);
  await browser.$(`#settings-panel-${section}`).waitForDisplayed();
}
async function checkCompactSourceCards(browser) {
  const heights=await browser.execute(()=>['steamDb','freeSteamKeys','zeros','fanatical'].map(source=>
    document.querySelector('[data-source-setting="'+source+'"]').getBoundingClientRect().height));
  assert.ok(heights[0]>0 && Math.max(...heights)-Math.min(...heights)<=1,'compact source card heights '+heights);
  assert.equal(await browser.$('[data-source-setting="zeros"] .source-setting-note, [data-source-setting="fanatical"] .source-setting-note').isExisting(),false);
  assert.equal(await browser.$('#source-enabled-fanatical').getAttribute('aria-describedby'),null);
}
async function openTechnicalDetails(browser) {
  const details=browser.$('.settings-technical-details');
  if(await details.getAttribute('open')===null) {
    await details.$('summary').scrollIntoView({block:'center'});
    await details.$('summary').click();
  }
}
async function saveSettings(browser = app.browser) {
  const save=browser.$('.settings-footer .dialog-actions .primary-button');
  if(await save.isEnabled()) await save.click();
  else await browser.$('.settings-footer .dialog-actions .secondary-button').click();
  await browser.$('[role="dialog"]').waitForExist({reverse:true});
}
async function clickCardArea(browser, selector, bottom = false) {
  const point=await browser.execute(({selector,bottom})=>{
    const rect=document.querySelector(selector).getBoundingClientRect();
    return {x:Math.round(rect.left+rect.width/2),y:Math.round(bottom?rect.bottom-4:rect.top+rect.height/2)};
  },{selector,bottom});
  await browser.performActions([{type:'pointer',id:'card-pointer',parameters:{pointerType:'mouse'},actions:[
    {type:'pointerMove',duration:0,origin:'viewport',...point},
    {type:'pointerDown',button:0},{type:'pointerUp',button:0},
  ]}]);
  await browser.releaseActions();
}
async function setClientSize(browser,width,height) {
  const rect=await browser.getWindowRect();
  const inner=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
  await browser.setWindowRect(rect.x,rect.y,width+rect.width-inner.width,height+rect.height-inner.height);
  await waitUntil(()=>browser.execute(({width,height})=>innerWidth===width&&innerHeight===height,{width,height}),`${width} × ${height} client area`);
}
const check = async (target = app) => {
  const button=target.browser.$('.source-actions .primary-button');
  await button.waitForEnabled();
  const before=(await snapshot(target)).monitor.lastStartedAtUtc;
  await button.click();
  await waitUntil(async () => {const state=await snapshot(target);return !state.monitor.isChecking && state.monitor.lastStartedAtUtc!==before;},'new check complete');
  await button.waitForEnabled();
};
before(async () => {root=await createProfile();app=await launchApp(root);},{timeout:60_000});
afterEach(async context => {
  if(context.passed === false && app) {
    const slug=context.name.toLowerCase().replace(/[^a-z0-9]+/g,'-').slice(0,100);
    await app.browser.saveScreenshot(path.join(report,`failure-${slug}.png`)).catch(()=>{});
    const diagnostics=await app.browser.execute(async()=>({
      alerts:[...document.querySelectorAll('[role="alert"]')].map(element=>element.textContent),
      selectedFolder:document.querySelector('[data-testid="log-directory-draft"]')?.textContent,
      activeFile:document.querySelector('[data-testid="log-active-file"]')?.textContent,
      pickerDisabled:document.querySelector('[data-testid="choose-log-directory"]')?.disabled,
      logging:await window.__TAURI_INTERNALS__.invoke('get_logging_state'),
    })).catch(error=>({error:error.message}));
    await fs.writeFile(path.join(report,`failure-${slug}.json`),JSON.stringify(diagnostics,null,2)+'\n');
  }
});
after(async () => {
  try { if(app) await app.stop(); }
  finally { if(root) await preserveProfile(root,report); }
});

test('choosing the first check mode saves it and starts the native monitor',async()=>{
  for(const [mode,historyCount] of [['silent',0],['notifyCurrent',3]]) {
    const onboardingRoot=await createProfile();
    const onboardingReport=path.join(report,'first-launch-'+mode);
    await fs.mkdir(onboardingReport);
    let onboardingApp;
    try {
      onboardingApp=await launchApp(onboardingRoot,{unconfigured:true});
      const dialog=()=>onboardingApp.browser.$('[aria-labelledby="first-launch-title"]');
      await dialog().waitForDisplayed();
      const before=await snapshot(onboardingApp);
      assert.equal(before.initialSyncChoiceRequired,true);
      assert.equal(before.offerStartupChoice,false);
      assert.equal(before.settings.initialSyncMode,null);
      assert.equal(before.settings.startAtLogin,false);
      assert.equal(before.settings.zerosEnabled,true);
      assert.equal(before.monitor.lastStartedAtUtc,null);
      assert.equal(await dialog().$('#first-launch-start-at-login').isExisting(),false);
      if(mode==='silent') {
        await onboardingApp.stop();onboardingApp=undefined;
        onboardingApp=await launchApp(onboardingRoot,{unconfigured:true});
        await dialog().waitForDisplayed();
        assert.equal((await snapshot(onboardingApp)).settings.initialSyncMode,null);
        assert.equal((await snapshot(onboardingApp)).monitor.lastStartedAtUtc,null);
      }

      await dialog().$('[data-first-launch-mode="'+mode+'"]').click();
      await dialog().waitForExist({reverse:true});
      await waitUntil(async()=>{
        const {counts,monitor}=await snapshot(onboardingApp);
        return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null&&counts.trackedGiveaways===3;
      },'sources finish their first check automatically');
      const saved=await snapshot(onboardingApp);
      assert.equal(saved.settings.initialSyncMode,mode);
      assert.equal(saved.settings.startAtLogin,false);
      assert.equal(saved.initialSyncChoiceRequired,false);
      assert.equal(saved.counts.notificationHistory,historyCount);
    } finally {
      try {if(onboardingApp) await onboardingApp.stop();}
      finally {await preserveProfile(onboardingRoot,onboardingReport);}
    }
  }
},{timeout:180_000});

test('native first setup shows country search and starts the other sources when Epic is skipped',async()=>{
  const setupRoot=await createProfile();
  const setupReport=path.join(report,'first-setup-epic-region');
  await fs.mkdir(setupReport);
  let setupApp;
  try {
    setupApp=await launchApp(setupRoot,{unconfigured:true,offerStartupSetup:true,epicGamesRegion:'DE'});
    const browser=setupApp.browser;
    const country=()=>browser.$('#first-launch-epic-country');
    const search=()=>browser.$('#first-launch-country-search');
    const epic=()=>browser.$('#first-launch-epic-enabled');
    const focused=id=>waitUntil(()=>browser.execute(id=>document.activeElement?.id===id,id),'focus returns to '+id);
    const setupControls=()=>browser.execute(()=>({
      view:document.querySelector('dialog.first-launch-dialog')?.dataset.firstLaunchView,
      checked:document.querySelector('#first-launch-epic-enabled')?.checked,
      country:document.querySelector('#first-launch-epic-enabled')?.dataset.country,
      countryControlPresent:!!document.querySelector('#first-launch-epic-country'),
      countryHint:document.querySelector('#first-launch-epic-country-hint')?.textContent?.trim(),
      firstCheck:!!document.querySelector('[data-first-launch-mode="silent"]'),
    }));
    const pickerRows=()=>browser.execute(() => {
      const list=document.querySelector('#first-launch-country-list');
      const rows=[...list.querySelectorAll('[role="option"]')];
      const selected=rows.find(row=>row.getAttribute('aria-selected')==='true');
      const bounds=list.getBoundingClientRect();
      const selectedBounds=selected?.getBoundingClientRect();
      return {
        selected:selected?.dataset.country,
        selectedVisible:!!selectedBounds&&selectedBounds.top>=bounds.top-1&&selectedBounds.bottom<=bounds.bottom+1,
        active:rows.filter(row=>row.dataset.active==='true').map(row=>row.dataset.country),
        activeDescendant:document.querySelector('#first-launch-country-search').getAttribute('aria-activedescendant'),
        selectedOutline:getComputedStyle(selected).outlineStyle,
      };
    });
    await browser.$('dialog.first-launch-dialog[open]').waitForDisplayed();
    const initial=await snapshot(setupApp);
    const original=initial.settings;
    assert.equal(initial.offerStartupChoice,true);
    assert.equal(original.epicGamesStoreEnabled,true);
    assert.equal(original.epicGamesCountry,'DE');
    assert.equal(original.steamCountry,'DE');
    const steam=()=>browser.$('#first-launch-steam-country');
    assert.equal(await steam().getAttribute('data-value'),'DE');
    assert.equal((await setupControls()).checked,true);
    assert.equal((await setupControls()).country,'DE');

    for(const language of ['en','ru']) {
      await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...original,languageCode:language});
      const title=language==='ru'?'Первая настройка':'First setup';
      await waitUntil(()=>browser.execute(({language,title})=>document.documentElement.lang===language &&
        document.querySelector('#first-launch-title')?.textContent?.trim()===title,{language,title}),'first setup title '+language);
      const offStatus=language==='ru'?'Источник выключен.':'Source is off.';
      for(const width of [760,960]) {
        await setClientSize(browser,width,600);
        await browser.execute(()=>{document.querySelector('.first-launch-dialog').scrollTop=0;});
        await browser.saveScreenshot(path.join(setupReport,language+'-'+width+'x600.png'));
        await steam().click();
        await focused('first-launch-country-search');
        assert.equal(await browser.$('#first-launch-title').getText(),language==='ru'?'Страна магазина Steam':'Steam store country');
        assert.equal((await pickerRows()).selected,'DE');
        await browser.saveScreenshot(path.join(setupReport,language+'-'+width+'x600-steam.png'));
        await browser.keys('Escape');
        await focused('first-launch-steam-country');
        await country().click();
        await focused('first-launch-country-search');
        const picker=await setupControls();
        assert.equal(picker.view,'country');
        assert.equal(picker.firstCheck,false);
        const neutral=await pickerRows();
        assert.equal(neutral.selected,'DE');
        assert.equal(neutral.selectedVisible,true);
        assert.deepEqual(neutral.active,[]);
        assert.equal(neutral.activeDescendant,null);
        assert.equal(neutral.selectedOutline,'none');
        await browser.saveScreenshot(path.join(setupReport,language+'-'+width+'x600-country.png'));
        await browser.keys('ArrowDown');
        const keyboard=await pickerRows();
        assert.deepEqual(keyboard.active,['DE']);
        assert.equal(keyboard.activeDescendant,'first-launch-country-option-DE');
        assert.equal(keyboard.selectedOutline,'solid');
        await browser.saveScreenshot(path.join(setupReport,language+'-'+width+'x600-country-keyboard.png'));
        await browser.keys('Escape');
        await focused('first-launch-epic-country');
        assert.equal((await setupControls()).view,'setup');
        await epic().click();
        const skipped=await setupControls();
        assert.equal(skipped.checked,false);
        assert.equal(skipped.countryControlPresent,false);
        assert.equal(skipped.country,'DE');
        assert.equal(skipped.countryHint,offStatus);
        await browser.saveScreenshot(path.join(setupReport,language+'-'+width+'x600-epic-off.png'));
        await epic().click();
        const enabled=await setupControls();
        assert.equal(enabled.checked,true);
        assert.equal(enabled.countryControlPresent,true);
        assert.equal(enabled.country,'DE');
      }
    }

    await steam().click();
    await focused('first-launch-country-search');
    await search().setValue('RU');
    await browser.$('#first-launch-country-option-RU').click();
    await focused('first-launch-steam-country');
    assert.equal(await steam().getAttribute('data-value'),'RU');
    assert.equal((await setupControls()).country,'DE');
    await country().click();
    await focused('first-launch-country-search');
    await search().setValue('япония');
    const japan=browser.$('#first-launch-country-list [data-country="JP"]');
    await japan.waitForDisplayed();
    await japan.click();
    await focused('first-launch-epic-country');
    assert.equal((await setupControls()).country,'JP');
    await epic().click();
    const skipped=await setupControls();
    assert.equal(skipped.checked,false);
    assert.equal(skipped.countryControlPresent,false);
    assert.equal(skipped.country,'JP');
    const beforeSave=await snapshot(setupApp);
    assert.equal(beforeSave.settings.epicGamesStoreEnabled,true);
    assert.equal(beforeSave.settings.epicGamesCountry,'DE');
    assert.equal(beforeSave.settings.steamCountry,'DE');
    assert.equal(beforeSave.monitor.lastStartedAtUtc,null);
    await browser.$('#first-launch-start-at-login').click();
    await browser.$('#first-launch-close-exit').click();
    await browser.$('[data-first-launch-mode="silent"]').click();
    await waitUntil(()=>browser.execute(()=>!document.querySelector('dialog.first-launch-dialog')),'first setup saves and closes');
    const saved=await snapshot(setupApp);
    assert.equal(saved.settings.epicGamesCountry,'JP');
    assert.equal(saved.settings.steamCountry,'RU');
    assert.equal(saved.settings.epicGamesStoreEnabled,false);
    assert.equal(saved.settings.startAtLogin,false);
    assert.equal(saved.settings.keepRunningInTray,false);
    assert.equal(saved.settings.initialSyncMode,'silent');
    assert.equal(saved.offerStartupChoice,false);
    await waitUntil(async()=>{
      const {monitor}=await snapshot(setupApp);
      return monitor.sourceStates.some(source=>source.source==='giveeClub'&&source.phase==='ok'&&source.lastCompletedAtUtc!==null);
    },'another source finishes the first check');
    const epicState=(await snapshot(setupApp)).monitor.sourceStates.find(source=>source.source==='epicGamesStore');
    assert.equal(epicState.phase,'disabled');
    assert.equal(epicState.lastStartedAtUtc,null);

    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'sources');
    const sourceToggle=browser.$('#source-enabled-epicGamesStore');
    await sourceToggle.scrollIntoView({block:'nearest'});
    await sourceToggle.click();
    await waitUntil(()=>browser.execute(()=>document.querySelector('#epic-games-country')?.dataset.value==='JP'),
      'previously selected Epic country is still available in settings');
    await saveSettings(browser);
    const reenabled=(await snapshot(setupApp)).settings;
    assert.equal(reenabled.epicGamesCountry,'JP');
    assert.equal(reenabled.steamCountry,'RU');
    assert.equal(reenabled.epicGamesStoreEnabled,true);
  } finally {
    try {if(setupApp) await setupApp.stop();}
    finally {await preserveProfile(setupRoot,setupReport);}
  }
},{timeout:120_000});

test('native first setup can cancel country search and continue without an Epic region',async()=>{
  const setupRoot=await createProfile();
  const setupReport=path.join(report,'first-setup-no-epic-region');
  await fs.mkdir(setupReport);
  let setupApp;
  try {
    setupApp=await launchApp(setupRoot,{unconfigured:true,offerStartupSetup:true});
    const browser=setupApp.browser;
    const dialog=browser.$('[aria-labelledby="first-launch-title"]');
    await dialog.waitForDisplayed();
    assert.equal((await snapshot(setupApp)).settings.epicGamesCountry,null);
    assert.equal(await browser.$('#first-launch-steam-country').getAttribute('data-value'),'');
    assert.equal(await browser.$('#first-launch-epic-enabled').getProperty('checked'),false);
    assert.equal(await browser.$('#first-launch-epic-country').isExisting(),false);
    const offHint=await browser.execute(() => ({
      language:document.documentElement.lang,
      text:document.querySelector('#first-launch-epic-country-hint')?.textContent?.trim(),
    }));
    assert.equal(offHint.text,offHint.language==='ru'?'Источник выключен.':'Source is off.');
    await setClientSize(browser,960,600);
    await browser.saveScreenshot(path.join(setupReport,offHint.language+'-960x600-epic-off.png'));
    await browser.$('#first-launch-epic-enabled').click();
    await browser.$('#first-launch-country-search').waitForDisplayed();
    await browser.$('#first-launch-country-back').click();
    await waitUntil(()=>browser.execute(()=>document.activeElement?.id==='first-launch-epic-enabled'),'focus returns to Epic checkbox');
    assert.equal(await browser.$('#first-launch-epic-enabled').getProperty('checked'),false);
    assert.equal((await snapshot(setupApp)).monitor.lastStartedAtUtc,null);
    await dialog.$('#first-launch-start-at-login').click();
    await dialog.$('#first-launch-close-exit').click();
    await dialog.$('[data-first-launch-mode="silent"]').click();
    await dialog.waitForExist({reverse:true});
    const saved=(await snapshot(setupApp)).settings;
    assert.equal(saved.epicGamesCountry,null);
    assert.equal(saved.steamCountry,null);
    assert.equal(saved.epicGamesStoreEnabled,false);
    assert.equal(saved.initialSyncMode,'silent');
  } finally {
    try {if(setupApp) await setupApp.stop();}
    finally {await preserveProfile(setupRoot,setupReport);}
  }
},{timeout:90_000});

test('real Rust and SQLite: baseline, new giveaway, no duplicate, settings and history survive restart',async () => {
  await waitUntil(async () => {
    const {monitor}=await snapshot();
    return !monitor.isChecking && monitor.lastSuccessfulCheckUtc !== null;
  },'initial baseline');
  const mainWindow=JSON.parse(await fs.readFile(path.join(repository,'src/GiveawayScout.Desktop/src-tauri/tauri.ui-tests.conf.json'),'utf8')).app.windows.find(window=>window.label==='main');
  const startup=await app.browser.execute(()=>({
    width:innerWidth,height:innerHeight,pageScroll:document.documentElement.scrollHeight>innerHeight,
    actionsBottom:document.querySelector('.source-actions').getBoundingClientRect().bottom,
  }));
  assert.equal(startup.width,mainWindow.width);
  assert.equal(startup.height,mainWindow.height);
  assert.equal(startup.pageScroll,false);
  assert.ok(startup.actionsBottom<=startup.height);
  // This native driver's moveTo dispatches a synthetic MouseEvent, which does
  // not activate CSS :hover. Chrome covers the actual hover color; WebView2
  // verifies that the row reaches and receives hits at its right content edge.
  const sourceEdge=await app.browser.execute(()=>{
    const list=document.querySelector('.source-list'),row=document.querySelector('[data-source="giveeClub"] .source-row');
    const bounds=list.getBoundingClientRect(),entry=row.getBoundingClientRect();
    return {scrolling:list.scrollHeight>list.clientHeight,rightGap:bounds.right-parseFloat(getComputedStyle(list).borderRightWidth)-entry.right,
      rightPixelIsRow:row.contains(document.elementFromPoint(entry.right-2,entry.top+entry.height/2))};
  });
  if(!sourceEdge.scrolling) assert.ok(Math.abs(sourceEdge.rightGap)<=1,JSON.stringify(sourceEdge));
  assert.equal(sourceEdge.rightPixelIsRow,true,JSON.stringify(sourceEdge));
  await app.browser.saveScreenshot(path.join(report,'startup-compact.png'));
  const initialSettings=(await snapshot()).settings;
  assert.deepEqual(initialSettings.sourceCheckIntervals,{freeSteamKeys:60,giveeClub:60,gamesForFarm:60,zeros:60,gamerPower:60,epicGamesStore:60,steamDb:60,fanatical:60});
  assert.equal(initialSettings.gamerPowerEnabled,true);
  assert.equal(initialSettings.epicGamesStoreEnabled,false);
  assert.equal(initialSettings.epicGamesCountry,null);
  assert.equal(initialSettings.steamDbEnabled,true);
  assert.equal(initialSettings.fanaticalEnabled,true);
  assert.equal(initialSettings.zerosEnabled,true);
  assert.equal((await snapshot()).counts.trackedGiveaways,3);
  assert.equal((await snapshot()).counts.notificationHistory,0);
  assert.equal((await readEvents(root)).filter(e=>e.kind==='notification').length,0);

  await app.browser.$('.header-button').click();
  const expectedIntervals={freeSteamKeys:15,giveeClub:120,gamesForFarm:45,zeros:90,gamerPower:35,epicGamesStore:50,steamDb:75,fanatical:30};
  for(const [source, minutes] of Object.entries(expectedIntervals)) {
    await app.browser.$('#check-interval-'+source).setValue(String(minutes));
  }
  await app.browser.$('.dialog-actions .primary-button').click();
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});

  await setScenario(root,'newGiveaway');
  await check();
  await app.browser.$('.history-item.unread').waitForDisplayed();
  await app.browser.saveScreenshot(path.join(report,'main-compact-history.png'));
  assert.equal((await snapshot()).counts.notificationHistory,1);
  const events=await readEvents(root);
  const notification=events.filter(e=>e.kind==='notification');
  assert.equal(notification.length,1);
  assert.match(notification[0].title,/E2E new Steam game/);
  assert.match(notification[0].activation,/^giveaway-scout:\/\/notification\/[a-f0-9-]{36}$/);
  await check();
  assert.equal((await snapshot()).counts.notificationHistory,1);
  assert.equal((await readEvents(root)).filter(e=>e.kind==='notification').length,1);

  await app.stop();app=null;
  app=await launchApp(root);
  await waitUntil(async () => (await snapshot()).monitor.lastSuccessfulCheckUtc !== null,'restart check');
  assert.deepEqual((await snapshot()).settings.sourceCheckIntervals,expectedIntervals);
  await app.browser.$('.header-button').click();
  for(const [source, minutes] of Object.entries(expectedIntervals)) {
    assert.equal(await app.browser.$('#check-interval-'+source).getValue(),String(minutes));
  }
  await app.browser.keys('Escape');
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.equal((await snapshot()).counts.notificationHistory,1);
  assert.equal((await snapshot()).counts.unreadNotifications,1);
  assert.equal((await readEvents(root)).filter(e=>e.kind==='notification').length,1);
  await app.browser.$('.history-item.unread .history-open').click();
  await app.browser.$('.history-item.unread').waitForExist({reverse:true});
  assert.equal((await snapshot()).counts.unreadNotifications,0);
  const final=await readEvents(root);
  assert.deepEqual(final.filter(e=>e.kind==='openUrl').map(e=>e.url),['https://givee.club/event/900003']);
  assert.equal(final.filter(e=>e.kind==='attention').at(-1).unread,0);
},{timeout:120_000});

test('source failure is visible, preserves data and recovers',async () => {
  await setScenario(root,'sourceFailure');
  await check();
  const failed=await snapshot();
  assert.match(failed.monitor.lastError,/Givee Club: UI_TEST_SOURCE_UNAVAILABLE/);
  assert.equal(failed.monitor.sourceFailures[0].reason.code,'connection');
  await waitUntil(async () => (await app.browser.$('[data-source="giveeClub"] .source-phase').getText()).includes('Error'),'localized source error shown in UI');
  const details=app.browser.$('[data-source="giveeClub"] .source-details');
  await details.$('summary').click();
  assert.equal(await details.$('.setting-error').getText(),'Connection to the source failed.');
  assert.equal(await details.$$('p').length,1);
  assert.equal(await app.browser.execute(()=>document.body.textContent.includes('UI_TEST_SOURCE_UNAVAILABLE')),false);
  assert.equal((await app.browser.$('.status-panel').getText()).includes('UI_TEST_SOURCE_UNAVAILABLE'),false);
  assert.equal(failed.counts.notificationHistory,1);
  assert.equal(failed.counts.trackedGiveaways,4);
  await setScenario(root,'newGiveaway');
  await check();
  assert.equal((await snapshot()).monitor.lastError,null);
  await waitUntil(async () => !(await app.browser.$('[data-source="giveeClub"] .source-phase').getText()).includes('Error'),'source error cleared in UI');
  await details.waitForExist({reverse:true});
  assert.equal((await readEvents(root)).filter(e=>e.kind==='notification').length,1);
},{timeout:45_000});

test('source details show a rounded keyboard focus outline without a mouse outline',async()=>{
  const focusRoot=await createProfile();
  const evidence=path.join(report,'source-details-focus');
  await fs.mkdir(evidence);
  let target;
  try {
    await setScenario(focusRoot,'gamesForFarmFailure');
    target=await launchApp(focusRoot);
    const browser=target.browser;
    const details=browser.$('[data-source="gamesForFarm"] .source-details');
    const summary=details.$('summary');
    const input=action=>flaui(target,focusRoot,evidence,'--source-details',action);
    const state=()=>browser.execute(()=>{
      const element=document.querySelector('[data-source="gamesForFarm"] .source-details summary');
      const style=getComputedStyle(element);
      return {open:element.parentElement.open,focused:document.activeElement===element,
        focusVisible:element.matches(':focus-visible'),outline:style.outlineStyle,width:style.outlineWidth,
        offset:style.outlineOffset,color:style.outlineColor,radius:style.borderRadius};
    });
    await summary.waitForDisplayed();
    const failure=(await snapshot(target)).monitor.sourceFailures.find(entry=>entry.source==='gamesForFarm');
    assert.equal(failure.reason.code,'connection');
    assert.match(failure.message,/https:\/\/give\.gamesforfarm\.com\//);

    for(const width of [760,960]) {
      await setClientSize(browser,width,600);
      await summary.scrollIntoView({block:'center'});
      // Start each pointer check without the focus left by the preceding keyboard check.
      await browser.execute(()=>document.querySelector('[data-source="gamesForFarm"] .source-details summary').blur());
      assert.equal((await state()).open,false);
      assert.equal((await state()).focused,false);
      await input('pointer');
      await waitUntil(async()=>{const current=await state();return current.open&&current.focused;},'pointer opens and focuses source details');
      const pointer=await state();
      assert.equal(pointer.focusVisible,false);
      assert.equal(pointer.outline,'none');
      await browser.saveScreenshot(path.join(evidence,`${width}x600-pointer.png`));

      await input('keyboard');
      await waitUntil(async()=>{const current=await state();return current.focused&&current.focusVisible;},'Tab focuses source details');
      assert.deepEqual(await state(),{open:true,focused:true,focusVisible:true,outline:'solid',width:'2px',offset:'2px',
        color:'rgb(120, 137, 219)',radius:'4px'});
      await browser.saveScreenshot(path.join(evidence,`${width}x600-keyboard.png`));

      await input('enter');
      await waitUntil(async()=>!(await state()).open,'Enter collapses source details');
      await input('space');
      await waitUntil(async()=>(await state()).open,'Space opens source details');
      await input('enter');
      await waitUntil(async()=>!(await state()).open,'source details close again');
    }
    await setScenario(focusRoot,'baseline');
    await check(target);
    await details.waitForExist({reverse:true});
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(focusRoot,evidence);}
  }
},{timeout:120_000});

test('Zeros uses real parser and SQLite: silent baseline, single alert, HTTPS link and persisted opt-out',async () => {
  const source=()=>app.browser.$('[data-source="zeros"] .source-row');
  await source().scrollIntoView({block:'nearest'});
  assert.equal(await source().getAttribute('aria-checked'),'true');
  assert.equal(await source().$('div > span').getText(),'Steam');
  assert.equal((await snapshot()).counts.trackedGiveaways,4);
  assert.equal((await snapshot()).counts.notificationHistory,1);
  await setScenario(root,'zerosGiveaway');
  await check();
  assert.equal((await snapshot()).counts.notificationHistory,2);
  const history=await app.browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_notification_history'));
  const record=history.find(item=>item.source==='zeros');
  assert.equal(record.title,'E2E Zeros new Steam game');
  assert.equal(record.url,'https://zeros.group/free/');
  await check();
  assert.equal((await snapshot()).counts.notificationHistory,2);
  await waitUntil(async ()=>(await readEvents(root)).filter(e=>e.kind==='notification').length===2,'Zeros notification request');
  await app.browser.$('.history-item.unread .history-open').click();
  await waitUntil(async ()=>(await snapshot()).counts.unreadNotifications===0,'Zeros marked read');
  assert.equal((await readEvents(root)).filter(e=>e.kind==='openUrl').at(-1).url,'https://zeros.group/free/');
  await source().scrollIntoView({block:'nearest'});
  await source().click();
  await waitUntil(async ()=>(await snapshot()).settings.zerosEnabled===false,'Zeros opt-out saved');
  await app.stop();app=null;app=await launchApp(root);
  await waitUntil(async ()=>(await snapshot()).monitor.lastSuccessfulCheckUtc!==null,'restart with Zeros');
  assert.equal((await snapshot()).settings.zerosEnabled,false);
  assert.equal(await source().getAttribute('aria-checked'),'false');
  assert.equal((await snapshot()).counts.notificationHistory,2);
  assert.equal((await readEvents(root)).filter(e=>e.kind==='notification').length,2);
  await source().scrollIntoView({block:'nearest'});
  await source().click();
  await waitUntil(async ()=>(await snapshot()).settings.zerosEnabled,'Zeros enabled again');
},{timeout:90_000});

test('native Zeros failure has a stable reason and switches between English and Russian',async()=>{
  const {browser}=app;
  const evidence=path.join(report,'zeros-source');
  await fs.mkdir(evidence);
  await setScenario(root,'zerosConnectionLimit');
  await check();
  const failure=(await snapshot()).monitor.sourceFailures.find(entry=>entry.source==='zeros');
  assert.equal(failure.reason.code,'zerosConnectionLimit');
  assert.equal(failure.message,'Zeros rejected the connection; retry later');
  assert.equal(await browser.$('main h1').isExisting(),false);
  assert.equal(await browser.$('[data-source="giveeClub"] .source-row div > span').getText(),'Steam · Epic Games · GOG');
  assert.equal(await browser.$('[data-source="gamesForFarm"] .source-row div > span').getText(),'Steam');
  const original=await browser.getWindowRect();
  const detailsSelector='[data-source="zeros"] .source-details';
  // WebDriver can report a visible summary as hidden when its details is closed.
  const inspectPart=part=>browser.execute(({selector,part})=>{
    const details=document.querySelector(selector);
    const node=details.querySelector(':scope > '+part);
    node.scrollIntoView({block:'center',behavior:'instant'});
    const {left,top,width,height}=node.getBoundingClientRect();
    const visible=width>0&&height>0&&node.checkVisibility()&&
      node.contains(document.elementFromPoint(left+width/2,top+height/2));
    return {visible,open:details.open,text:node.textContent};
  },{selector:detailsSelector,part});
  for(const [language,caption,expected] of [
    ['en','Details','Zeros rejected the connection. Try again later.'],
    ['ru','Подробности','Zeros отклонил подключение. Повторите проверку позже.'],
  ]) {
    if(language==='ru') {
      await browser.$('.header-button').click();
      await selectSettingsSection(browser,'application');
      await browser.$('button=Русский').click();
      await saveSettings(browser);
    }
    await waitUntil(()=>browser.execute(expected=>document.documentElement.lang===expected,language),'Zeros failure language '+language);
    await browser.$(detailsSelector+' > summary').waitForExist();
    const summary=await inspectPart('summary');
    assert.equal(summary.visible,true);
    assert.equal(summary.text,caption);
    if(!summary.open) {
      await browser.saveScreenshot(path.join(evidence,language+'-failure-closed.png'));
      await browser.$(detailsSelector+' > summary').click();
    }
    await waitUntil(()=>browser.execute(selector=>document.querySelector(selector)?.open,detailsSelector),'Zeros details expanded '+language);
    assert.equal(await browser.$$(detailsSelector+' .setting-error').length,1);
    assert.equal(await browser.$('[data-source="zeros"] .source-diagnostic').isExisting(),false);
    assert.equal(await browser.execute(text=>document.body.textContent.includes(text),failure.message),false);
    for(const [width,height] of [[960,600],[1100,740]]) {
      await setClientSize(browser,width,height);
      assert.deepEqual(await inspectPart('p.setting-error'),{visible:true,open:true,text:expected});
      await browser.saveScreenshot(path.join(evidence,`${language}-${width}x${height}-failure.png`));
    }
  }
  await browser.setWindowRect(original.x,original.y,original.width,original.height);
  await browser.$('.header-button').click();
  await selectSettingsSection(browser,'application');
  await browser.$('button=English').click();
  await saveSettings(browser);
  await setScenario(root,'zerosGiveaway');
  await check();
  assert.deepEqual((await snapshot()).monitor.sourceFailures,[]);
  assert.equal((await snapshot()).counts.notificationHistory,2);
},{timeout:60_000});

test('native settings footer stays visible; dirty draft is protected and localized',async()=>{
  const initial=await snapshot();
  await app.browser.$('.header-button').click();
  assert.equal(await app.browser.$('.dialog-actions .primary-button').isEnabled(),false);
  assert.equal(await app.browser.$$('[role="tab"][data-settings-section]').length,6);
  const sections=[];
  for(const section of ['sources','notifications','application','network','diagnostics','updatesData']) {
    await selectSettingsSection(app.browser,section);
    if(section==='diagnostics') await openTechnicalDetails(app.browser);
    const geometry=await app.browser.execute(()=>{
      const body=document.querySelector('.settings-content'),footer=document.querySelector('.settings-footer');
      const header=document.querySelector('.dialog-header'),nav=document.querySelector('[role="tablist"]');
      const before={footer:footer.getBoundingClientRect().top,header:header.getBoundingClientRect().top,nav:nav.getBoundingClientRect().top};
      body.scrollTop=body.scrollHeight;
      const rect=element=>{const r=element.getBoundingClientRect();return {top:r.top,bottom:r.bottom,left:r.left,right:r.right,centerY:r.top+r.height/2};};
      return {overflow:body.scrollHeight>body.clientHeight,before,after:{footer:footer.getBoundingClientRect().top,header:header.getBoundingClientRect().top,nav:nav.getBoundingClientRect().top},
        body:rect(body),footer:rect(footer),header:rect(header),nav:rect(nav),viewport:innerHeight,
        status:rect(document.querySelector('.settings-footer-status')),actions:rect(document.querySelector('.dialog-actions')),
        visiblePanels:[...document.querySelectorAll('[role="tabpanel"]')].filter(panel=>panel.getClientRects().length>0).length};
    });
    sections.push({section,...geometry});
    assert.equal(geometry.visiblePanels,1,JSON.stringify(geometry));
    for(const key of ['footer','header','nav'])assert.ok(Math.abs(geometry.before[key]-geometry.after[key])<1,JSON.stringify(geometry));
    assert.ok(geometry.header.top>=0&&geometry.footer.bottom<=geometry.viewport,JSON.stringify(geometry));
    assert.ok(geometry.nav.right<=geometry.body.left+1,JSON.stringify(geometry));
    assert.ok(Math.abs(geometry.status.centerY-geometry.actions.centerY)<=1,JSON.stringify(geometry));
    assert.ok(geometry.status.right<=geometry.actions.left-8,JSON.stringify(geometry));
  }
  if(sections[0].viewport<=600)assert.ok(sections.some(section=>section.overflow),'long settings remain scrollable in the smaller window');
  await fs.writeFile(path.join(report,'settings-navigation-geometry.json'),JSON.stringify(sections,null,2)+'\n');
  await selectSettingsSection(app.browser,'sources');
  await app.browser.saveScreenshot(path.join(report,'settings-fixed-footer-english.png'));
  const controlsReport=path.join(report,'settings-controls');await fs.mkdir(controlsReport);
  const originalRect=await app.browser.getWindowRect(),originalInner=await app.browser.execute(()=>({width:innerWidth,height:innerHeight}));
  const chromeWidth=originalRect.width-originalInner.width,chromeHeight=originalRect.height-originalInner.height;
  const controlMeasurements=[];
  for(const language of ['en','ru']) {
    if(language==='ru') {
      await selectSettingsSection(app.browser,'application');await app.browser.$('button=Русский').click();
      await app.browser.$('.dialog-actions .primary-button').click();await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
      await app.browser.$('.header-button').click();
    }
    await waitUntil(()=>app.browser.execute(expected=>document.documentElement.lang===expected,language),'settings screenshot language '+language);
    for(const [width,height] of [[1100,740],[960,600],[760,600]]) {
      await app.browser.setWindowRect(originalRect.x,originalRect.y,width+chromeWidth,height+chromeHeight);
      await waitUntil(async()=>await app.browser.execute(size=>innerWidth===size.width&&innerHeight===size.height,{width,height}),'exact settings control client size '+width+'x'+height);
      if(width===960) {
        for(const section of ['notifications','application','network','diagnostics','updatesData']) {
          await selectSettingsSection(app.browser,section);
          await app.browser.saveScreenshot(path.join(controlsReport,language+'-960x600-'+section+'-clean.png'));
        }
      }
      await selectSettingsSection(app.browser,'sources');
      await app.browser.saveScreenshot(path.join(controlsReport,language+'-'+width+'x'+height+'-sources-clean.png'));
      const zeros=app.browser.$('#source-enabled-zeros');
      assert.equal(await zeros.isSelected(),true);
      await checkCompactSourceCards(app.browser);
      await app.browser.$('label[for="source-enabled-zeros"] > span').click();
      await app.browser.$('#check-interval-freeSteamKeys').setValue('1');
      await app.browser.execute(()=>document.querySelector('#source-enabled-freeSteamKeys').focus());
      assert.equal(await app.browser.$('.dialog-actions .primary-button').isEnabled(),false);
      assert.equal(await app.browser.$('.settings-validation-link').isDisplayed(),true);
      const validation=await app.browser.execute(()=>{
        const rect=element=>{const r=element.getBoundingClientRect();return {left:r.left,right:r.right,centerY:r.top+r.height/2,bottom:r.bottom};};
        return {status:rect(document.querySelector('.settings-footer-status')),actions:rect(document.querySelector('.dialog-actions')),footer:rect(document.querySelector('.settings-footer')),
          pageOverflow:document.documentElement.scrollWidth>innerWidth||document.documentElement.scrollHeight>innerHeight,
          checked:document.querySelector('#source-enabled-freeSteamKeys').checked,unchecked:!document.querySelector('#source-enabled-zeros').checked,
          focusVisible:document.querySelector('#source-enabled-freeSteamKeys').matches(':focus-visible')};
      });
      assert.ok(Math.abs(validation.status.centerY-validation.actions.centerY)<=1,JSON.stringify(validation));
      assert.equal(validation.pageOverflow,false,JSON.stringify(validation));assert.equal(validation.checked,true);assert.equal(validation.unchecked,true);
      await app.browser.saveScreenshot(path.join(controlsReport,language+'-'+width+'x'+height+'-sources-dirty-validation.png'));
      await app.browser.$('#check-interval-freeSteamKeys').setValue(String(initial.settings.sourceCheckIntervals.freeSteamKeys));
      await app.browser.$('label[for="source-enabled-zeros"] > span').click();
      assert.equal(await app.browser.$('.dialog-actions .primary-button').isEnabled(),false);
      await selectSettingsSection(app.browser,'application');
      const trigger=app.browser.$('#autostart-target');await trigger.scrollIntoView({block:'center'});
      assert.equal(await trigger.isEnabled(),false,'the native e2e development build preserves its real autostart restriction');
      assert.equal(await app.browser.$('#start-at-login').isEnabled(),false);
      assert.equal(await app.browser.$('[role="listbox"]').isExisting(),false);
      await app.browser.saveScreenshot(path.join(controlsReport,language+'-'+width+'x'+height+'-application-disabled.png'));
      controlMeasurements.push({language,width,height,validation,application:{isDevelopment:true,autostartDisabled:true,popup:'not opened; selected/hover/keyboard states covered by real Chrome with fake release-mode IPC'}});
    }
  }
  await fs.writeFile(path.join(controlsReport,'geometry.json'),JSON.stringify(controlMeasurements,null,2)+'\n');
  await app.browser.$('button=English').click();await app.browser.$('.dialog-actions .primary-button').click();
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
  await app.browser.setWindowRect(originalRect.x,originalRect.y,originalRect.width,originalRect.height);
  await app.browser.$('.header-button').click();
  await app.browser.$('#check-interval-freeSteamKeys').setValue(String(initial.settings.sourceCheckIntervals.freeSteamKeys+1));
  await selectSettingsSection(app.browser,'network');
  assert.equal((await snapshot()).settings.sourceCheckIntervals.freeSteamKeys,initial.settings.sourceCheckIntervals.freeSteamKeys,'section navigation does not autosave');
  await selectSettingsSection(app.browser,'sources');
  assert.equal(await app.browser.$('#check-interval-freeSteamKeys').getValue(),String(initial.settings.sourceCheckIntervals.freeSteamKeys+1));
  await app.browser.keys('Escape');
  await app.browser.$('.settings-close-prompt').waitForDisplayed();
  await app.browser.saveScreenshot(path.join(report,'settings-unsaved-english.png'));
  assert.equal((await snapshot()).settings.sourceCheckIntervals.freeSteamKeys,initial.settings.sourceCheckIntervals.freeSteamKeys);
  await app.browser.$('button=Discard changes').click();
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
  await app.browser.$('.header-button').click();
  await selectSettingsSection(app.browser,'application');
  await app.browser.$('button=Русский').click();
  await app.browser.$('.dialog-actions .primary-button').click();
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
  await app.browser.$('.header-button').click();
  await app.browser.$('#check-interval-freeSteamKeys').setValue(String(initial.settings.sourceCheckIntervals.freeSteamKeys+1));
  await app.browser.keys('Escape');
  await app.browser.$('.settings-close-prompt').waitForDisplayed();
  assert.match(await app.browser.$('.settings-draft-status').getText(),/несохранённые/);
  const dirtyBounds=await app.browser.execute(()=>({
    top:document.querySelector('.dialog-header').getBoundingClientRect().top,
    bottom:document.querySelector('.settings-footer').getBoundingClientRect().bottom,
    height:innerHeight,scroll:document.querySelector('.modal-backdrop').scrollTop,
    dialogTop:document.querySelector('.settings-dialog').getBoundingClientRect().top,
    dialogHeight:document.querySelector('.settings-dialog').getBoundingClientRect().height,
    maxHeight:getComputedStyle(document.querySelector('.settings-dialog')).maxHeight,
  }));
  assert.ok(dirtyBounds.top>=0 && dirtyBounds.bottom<=dirtyBounds.height,JSON.stringify(dirtyBounds));
  await app.browser.saveScreenshot(path.join(report,'settings-unsaved-russian.png'));
  await app.browser.$('button=Не сохранять').click();
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
  await app.browser.$('.header-button').click();
  await selectSettingsSection(app.browser,'application');
  await app.browser.$('button=English').click();
  await app.browser.$('.dialog-actions .primary-button').click();
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
  const final=await snapshot();
  assert.equal(final.settings.sourceCheckIntervals.freeSteamKeys,initial.settings.sourceCheckIntervals.freeSteamKeys);
  assert.deepEqual(final.counts,initial.counts);
},{timeout:60_000});

test('independent startup/close settings persist through Rust, SQLite and restart',async()=>{
  const before=await snapshot();
  // This .e2e.dev build skips OS autostart registration. Enable only the isolated
  // SQLite preference through IPC so the dependent checkbox can be exercised.
  await app.browser.execute(async settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{
    settings:{...settings,startAtLogin:true},
  }),before.settings);
  await app.browser.refresh();
  await app.browser.$('.header-button').waitForEnabled();
  const expectedVersion=JSON.parse(await fs.readFile(path.join(repository,'src/GiveawayScout.Desktop/package.json'),'utf8')).version;
  const appState=await app.browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_app_state'));
  assert.equal(appState.version,expectedVersion);
  for(const startup of [true,false]) {
    for(const close of [true,false]) {
      await app.browser.$('.header-button').click();
      await selectSettingsSection(app.browser,'application');
      for(const [id,value] of [['start-in-tray',startup],['keep-running-in-tray',close]]) {
        const input=await app.browser.$(`#${id}`);
        if(await input.isSelected()!==value) await input.click();
      }
      if(startup && close) {
        await app.browser.$('#start-in-tray').scrollIntoView({block:'center'});
        await app.browser.saveScreenshot(path.join(report,'settings-independent-tray-options.png'));
      }
      await saveSettings();
      const saved=await snapshot();
      assert.equal(saved.settings.startInTray,startup);
      assert.equal(saved.settings.keepRunningInTray,close);
      assert.deepEqual(saved.counts,before.counts);
    }
  }
  // The final close preference is false, so the owned process exits normally.
  await app.stop(); app=null; app=await launchApp(root);
  await waitUntil(async()=>(await snapshot()).monitor.lastSuccessfulCheckUtc!==null,'restart after preferences');
  const saved=await snapshot();
  assert.equal(saved.settings.startInTray,false);
  assert.equal(saved.settings.keepRunningInTray,false);
  await app.browser.$('.header-button').click();
  await selectSettingsSection(app.browser,'application');
  assert.equal(await app.browser.$('#start-in-tray').isEnabled(),true);
  await app.browser.keys('Escape');
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
  assert.deepEqual(saved.counts,before.counts);
},{timeout:90_000});

test('FlaUI invokes Settings and Close settings in this test process only',async () => {
  const dll=path.join(repository,'tests/GiveawayScout.WindowsUi/bin/Debug/net10.0-windows/GiveawayScout.WindowsUi.dll');
  const child=spawn(dotnet,[dll,'--test-pid',String(app.child.pid)],{stdio:['ignore','pipe','pipe'],windowsHide:true,timeout:20_000});
  let output='';child.stdout.on('data',chunk=>output+=chunk);child.stderr.on('data',chunk=>output+=chunk);
  const [code]=await once(child,'exit');
  await fs.writeFile(path.join(report,'flaui.txt'),output);
  assert.equal(code,0,output);
  await app.browser.$('[role="dialog"]').waitForExist({reverse:true});
},{timeout:30_000});

test('native log levels apply on save and persist with Windows source defaults',async()=>{
  const profile=await createProfile(),evidence=path.join(report,'log-levels');
  await fs.mkdir(evidence);
  const all={error:true,warn:true,info:true,debug:true};
  const none={error:false,warn:false,info:false,debug:false};
  const partial={...all,warn:false,debug:false};
  const layouts=[];
  let target;
  try {
    target=await launchApp(profile,{epicGamesRegion:'US'});
    const {browser}=target;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(target);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'first check with Fanatical');
    const {settings}=await snapshot(target);
    assert.deepEqual(settings.logLevels,all);
    assert.equal(settings.fanaticalEnabled,true);
    assert.equal(settings.sourceCheckIntervals.fanatical,60);
    assert.deepEqual(await browser.execute(()=>[...document.querySelectorAll('.source-entry[data-source]')]
      .slice(-3).map(row=>row.dataset.source)),['zeros','fanatical','epicGamesStore']);
    assert.equal(await browser.$('[data-source="fanatical"] .source-row').getAttribute('aria-checked'),'true');
    const log=path.join(profile,'logs','Giveaway Scout.log');
    // WebDriver treats a top-level error property as a protocol failure.
    const levels=async()=>Object.fromEntries(await browser.execute(()=>[...document.querySelectorAll('.log-level-options input')]
      .map(input=>[input.id.slice('log-level-'.length),input.checked])));
    const toggle=async key=>{
      const checkbox=browser.$('#log-level-'+key);
      await checkbox.scrollIntoView({block:'nearest'});
      await checkbox.click();
    };
    const open=async()=>{
      await browser.$('.header-button').click();
      await selectSettingsSection(browser,'diagnostics');
      await browser.$('#log-level-error').waitForDisplayed();
    };
    const capture=async (language,width,height,state)=>{
      await setClientSize(browser,width,height);
      const geometry=await browser.execute(()=>{
        const card=document.querySelector('#log-levels-title').parentElement;
        const panel=card.closest('.settings-content');
        panel.scrollTo({top:0,behavior:'instant'});
        const rect=panel.getBoundingClientRect();
        const inputs=[...card.querySelectorAll('input')].map(input=>input.getBoundingClientRect());
        return {
          count:inputs.length,
          fits:inputs.every(box=>box.width>0&&box.top>=rect.top-1&&box.bottom<=rect.bottom+1),
          overflow:panel.scrollWidth>panel.clientWidth||card.scrollWidth>card.clientWidth,
        };
      });
      layouts.push({language,width,height,state,...geometry});
      await browser.saveScreenshot(path.join(evidence,language+'-'+width+'x'+height+'-'+state+'.png'));
      assert.deepEqual(geometry,{count:4,fits:true,overflow:false});
    };
    await open();
    assert.deepEqual(await levels(),all);
    assert.equal(await browser.$('#log-file-size').getValue(),'5');
    assert.equal(await browser.$('#log-file-count').getValue(),'3');
    await toggle('warn');
    await toggle('debug');
    assert.deepEqual(await levels(),partial);
    assert.deepEqual((await snapshot(target)).settings.logLevels,all);
    await browser.keys('Escape');
    await browser.$('button=Discard changes').click();
    await browser.$('.settings-dialog').waitForExist({reverse:true});
    assert.deepEqual((await snapshot(target)).settings.logLevels,all);

    for(const language of ['en','ru']){
      if(language==='ru'){
        await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),
          {...settings,languageCode:language});
        await waitUntil(()=>browser.execute(()=>document.documentElement.lang==='ru'),'Russian diagnostics');
      }
      await setClientSize(browser,language==='en'?1100:760,language==='en'?740:600);
      await browser.$('.header-button').click();
      await selectSettingsSection(browser,'sources');
      await browser.execute(()=>document.querySelector('[data-source-setting="fanatical"]').scrollIntoView({block:'center',behavior:'instant'}));
      assert.equal(await browser.$('#source-enabled-fanatical').isSelected(),true);
      assert.equal(await browser.$('#check-interval-fanatical').getValue(),'60');
      await browser.saveScreenshot(path.join(evidence,language+'-sources.png'));
      await selectSettingsSection(browser,'diagnostics');
      assert.deepEqual(await levels(),all);
      const hint=await browser.$('#log-levels-hint').getText();
      await capture(language,1100,740,'all');
      await toggle('warn');
      await toggle('debug');
      await capture(language,760,600,'partial');
      await toggle('error');
      await toggle('info');
      assert.deepEqual(await levels(),none);
      assert.notEqual(await browser.$('#log-levels-hint').getText(),hint);
      await capture(language,760,600,'off');
      await saveSettings(browser);
      assert.deepEqual((await snapshot(target)).settings.logLevels,none);
      assert.equal((await loggingSnapshot(target)).restartRequired,false);
      const muted=(await fs.stat(log)).size;
      await check(target);
      assert.equal((await fs.stat(log)).size,muted);
      await open();
      await toggle('error');
      await toggle('info');
      await saveSettings(browser);
      assert.deepEqual((await snapshot(target)).settings.logLevels,partial);
      assert.equal((await loggingSnapshot(target)).restartRequired,false);
      await waitUntil(async()=>(await fs.stat(log)).size>muted,'logging resumes without restart');
    }
    await target.stop();target=null;
    target=await launchApp(profile,{epicGamesRegion:'US'});
    const saved=(await snapshot(target)).settings;
    assert.deepEqual(saved.logLevels,partial);
    assert.equal(saved.fanaticalEnabled,true);
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify({layouts,levels:saved.logLevels},null,2)+'\n');
  } catch(error) {
    if(target) await captureLoggingFailure(target,evidence);
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
},{timeout:120_000});

test('native log folder dialog cancels without edits, selects a draft and applies saved policy after restart',async()=>{
  const folderRoot=await createProfile();
  const folderReport=path.join(report,'log-folder');
  await fs.mkdir(folderReport);
  let folderApp;
  try {
    folderApp=await launchApp(folderRoot);
    await waitUntil(async()=>(await snapshot(folderApp)).monitor.lastSuccessfulCheckUtc!==null,'initial baseline before log settings');
    const defaultDirectory=path.join(folderRoot,'logs');
    const defaultFile=path.join(defaultDirectory,'Giveaway Scout.log');
    const customDirectory=path.join(folderRoot,'custom-logs');
    await fs.mkdir(customDirectory);
    const before=await snapshot(folderApp);
    const initial=await loggingSnapshot(folderApp);
    samePath(initial.activeFilePath,defaultFile);
    assert.equal(initial.maxFileSizeMb,5);
    assert.equal(initial.fileCount,3);
    assert.equal(initial.restartRequired,false);

    await openDiagnostics(folderApp.browser);
    const draft=()=>folderApp.browser.$('[data-testid="log-directory-draft"]');
    const originalDraft=await draft().getText();
    const choose=folderApp.browser.$('[data-testid="choose-log-directory"]');
    await choose.scrollIntoView({block:'center'});
    await Promise.all([flaui(folderApp,folderRoot,folderReport,'--folder-dialog','cancel'),choose.click()]);
    await choose.waitForEnabled();
    assert.equal(await draft().getText(),originalDraft);
    assert.equal((await snapshot(folderApp)).settings.logDirectory,null);
    await Promise.all([flaui(folderApp,folderRoot,folderReport,'--folder-dialog','select'),choose.click()]);
    await choose.waitForEnabled();
    samePath(await draft().getText(),customDirectory);
    assert.match(await folderApp.browser.$('.settings-draft-status').getText(),/unsaved/i);
    assert.equal((await snapshot(folderApp)).settings.logDirectory,null);
    samePath((await loggingSnapshot(folderApp)).activeFilePath,defaultFile);
    await folderApp.browser.$('#log-file-size').setValue('1');
    await folderApp.browser.$('#log-file-count').setValue('3');
    const open=folderApp.browser.$('[data-testid="open-log-directory"]');
    await open.scrollIntoView({block:'center'});
    await flaui(folderApp,folderRoot,folderReport,'--watch-log-folder','default',()=>open.click());
    await saveSettings(folderApp.browser);
    const saved=await snapshot(folderApp);
    samePath(saved.settings.logDirectory,customDirectory);
    assert.equal(saved.settings.logMaxFileSizeMb,1);
    assert.equal(saved.settings.logFileCount,3);
    assert.deepEqual(saved.counts,before.counts);
    const pending=await loggingSnapshot(folderApp);
    assert.equal(pending.restartRequired,true);
    assert.equal(pending.maxFileSizeMb,5);
    assert.equal(pending.fileCount,3);
    samePath(pending.activeFilePath,defaultFile);
    await folderApp.browser.$('.logging-status').waitForDisplayed();
    await folderApp.stop();folderApp=null;
    const oldLog=await fs.readFile(defaultFile);
    folderApp=await launchApp(folderRoot);
    await waitUntil(async()=>(await snapshot(folderApp)).monitor.lastSuccessfulCheckUtc!==null,'custom log directory restart');
    const applied=await loggingSnapshot(folderApp);
    samePath(applied.activeFilePath,path.join(customDirectory,'Giveaway Scout.log'));
    assert.equal(applied.maxFileSizeMb,1);
    assert.equal(applied.fileCount,3);
    assert.equal(applied.restartRequired,false);
    assert.equal(applied.lastError,null);
    assert.deepEqual(await fs.readFile(defaultFile),oldLog);
    await fs.access(applied.activeFilePath);
    await openDiagnostics(folderApp.browser);
    await folderApp.browser.$('[data-testid="default-log-directory"]').scrollIntoView({block:'center'});
    await folderApp.browser.$('[data-testid="default-log-directory"]').click();
    assert.equal(await draft().getText(),originalDraft);
    // A different unsaved folder must not affect what Open folder opens.
    await flaui(folderApp,folderRoot,folderReport,'--watch-log-folder','custom',()=>folderApp.browser.$('[data-testid="open-log-directory"]').click());
    await folderApp.browser.keys('Escape');
    await folderApp.browser.$('.settings-close-prompt').waitForDisplayed();
    await folderApp.browser.$('button=Discard changes').click();
    await folderApp.browser.$('[role="dialog"]').waitForExist({reverse:true});
    samePath((await snapshot(folderApp)).settings.logDirectory,customDirectory);
    await fs.writeFile(path.join(folderReport,'native-logging-state.json'),JSON.stringify({initial,pending,applied},null,2)+'\n');
  } catch(error) {
    if(folderApp) await captureLoggingFailure(folderApp,folderReport);
    throw error;
  } finally {
    try {if(folderApp) await folderApp.stop();}
    finally {await preserveProfile(folderRoot,folderReport);}
  }
},{timeout:120_000});

test('native Windows log rotation respects total file count and preserves other files and previous folders',async()=>{
  const rotationRoot=await createProfile();
  const rotationReport=path.join(report,'log-rotation');
  await fs.mkdir(rotationReport);
  let rotationApp;
  try {
    rotationApp=await launchApp(rotationRoot);
    const directory=path.join(rotationRoot,'custom-logs');
    const active=path.join(directory,'Giveaway Scout.log');
    const foreign=path.join(directory,'Giveaway Scout.backup.log');
    await fs.mkdir(directory);
    await fs.writeFile(foreign,'Foreign similarly-named file must remain.');
    await fs.writeFile(path.join(directory,'notes.txt'),'Foreign file must survive log cleanup.');
    const {settings}=await snapshot(rotationApp);
    await rotationApp.browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}), {
      ...settings,logDirectory:directory,logMaxFileSizeMb:1,logFileCount:3,
    });
    const prefixed=marker=>{
      const data=Buffer.alloc(999_999,'.');data.write(marker);return data;
    };
    for(let cycle=1;cycle<=3;cycle++) {
      await rotationApp.stop();rotationApp=null;
      await fs.writeFile(active,prefixed(`NATIVE_ROTATION_${cycle}\n`));
      rotationApp=await launchApp(rotationRoot);
      const state=await loggingSnapshot(rotationApp);
      samePath(state.activeFilePath,active);
      assert.equal(state.maxFileSizeMb,1);
      assert.equal(state.fileCount,3);
      assert.equal(state.restartRequired,false);
      assert.equal(state.lastError,null);
      await waitUntil(async()=>{
        try {return (await fs.readFile(path.join(directory,'Giveaway Scout.1.log'),'utf8')).startsWith(`NATIVE_ROTATION_${cycle}\n`);}
        catch(error) {if(error.code==='ENOENT') return false;throw error;}
      },'startup message rotates a native file at the configured decimal MB limit');
      assert.ok((await fs.stat(active)).size<1_000_000);
    }
    assert.deepEqual(await logNames(directory),['Giveaway Scout.1.log','Giveaway Scout.2.log','Giveaway Scout.log']);
    assert.ok((await fs.readFile(path.join(directory,'Giveaway Scout.1.log'),'utf8')).startsWith('NATIVE_ROTATION_3\n'));
    assert.ok((await fs.readFile(path.join(directory,'Giveaway Scout.2.log'),'utf8')).startsWith('NATIVE_ROTATION_2\n'));
    await openDiagnostics(rotationApp.browser);
    await rotationApp.browser.$('#log-file-count').setValue('1');
    await saveSettings(rotationApp.browser);
    assert.equal((await loggingSnapshot(rotationApp)).restartRequired,true);
    await rotationApp.stop();rotationApp=null;
    await fs.writeFile(active,prefixed('NATIVE_SINGLE_FILE\n'));
    rotationApp=await launchApp(rotationRoot);
    await waitUntil(async()=>!(await fs.readFile(active,'utf8')).startsWith('NATIVE_SINGLE_FILE\n'),'single-file rotation without an archive');
    assert.deepEqual(await logNames(directory),['Giveaway Scout.log']);
    assert.equal((await loggingSnapshot(rotationApp)).fileCount,1);
    assert.equal((await loggingSnapshot(rotationApp)).restartRequired,false);
    assert.equal(await fs.readFile(foreign,'utf8'),'Foreign similarly-named file must remain.');
    assert.equal(await fs.readFile(path.join(directory,'notes.txt'),'utf8'),'Foreign file must survive log cleanup.');

    await openDiagnostics(rotationApp.browser);
    await rotationApp.browser.$('#log-file-size').setValue('2');
    await rotationApp.browser.$('[data-testid="default-log-directory"]').scrollIntoView({block:'center'});
    await rotationApp.browser.$('[data-testid="default-log-directory"]').click();
    await saveSettings(rotationApp.browser);
    await rotationApp.stop();rotationApp=null;
    const previousFolderLog=await fs.readFile(active);
    rotationApp=await launchApp(rotationRoot);
    await waitUntil(async()=>(await snapshot(rotationApp)).monitor.lastSuccessfulCheckUtc!==null,'standard log folder restored');
    const restored=await loggingSnapshot(rotationApp);
    samePath(restored.activeFilePath,path.join(rotationRoot,'logs','Giveaway Scout.log'));
    assert.equal(restored.maxFileSizeMb,2);
    assert.equal(restored.fileCount,1);
    assert.equal(restored.restartRequired,false);
    assert.equal((await snapshot(rotationApp)).settings.logDirectory,null);
    assert.deepEqual(await fs.readFile(active),previousFolderLog);
    await fs.writeFile(path.join(rotationReport,'native-log-rotation.json'),JSON.stringify({files:await logNames(directory),restored},null,2)+'\n');
  } catch(error) {
    if(rotationApp) await captureLoggingFailure(rotationApp,rotationReport);
    throw error;
  } finally {
    try {if(rotationApp) await rotationApp.stop();}
    finally {await preserveProfile(rotationRoot,rotationReport);}
  }
},{timeout:180_000});

test('independent source batches preserve page order, reverse notification order and older history across restart',async()=>{
  await app.stop();app=null;
  const orderingRoot=await createProfile();
  const orderingReport=path.join(report,'ordering');
  await fs.mkdir(orderingReport);
  let orderingApp;
  const invoke=command=>orderingApp.browser.execute(name=>window.__TAURI_INTERNALS__.invoke(name),command);
  const state=()=>invoke('get_storage_snapshot');
  const history=()=>invoke('get_notification_history');
  const requests=async()=> (await readEvents(orderingRoot)).filter(event=>event.kind==='notification');
  const titles=records=>records.map(record=>record.title);
  const requestTitles=async()=> (await requests()).map(event=>event.title.match(/Order (?:Givee|Farm) [A-D]$/)?.[0]);
  async function assertOrder(expectedHistory,expectedRequests) {
    const records=await history();
    assert.deepEqual(titles(records),expectedHistory);
    await waitUntil(async()=>JSON.stringify(await orderingApp.browser.execute(()=>
      [...document.querySelectorAll('.history-item strong')].map(item=>item.textContent)))===JSON.stringify(expectedHistory),'UI history matches persisted order');
    assert.deepEqual(await requestTitles(),expectedRequests);
    const events=await requests();
    assert.equal(new Set(events.map(event=>event.activation)).size,events.length);
    for(const event of events) {
      const id=event.activation?.match(/^giveaway-scout:\/\/notification\/([a-f0-9-]{36})$/)?.[1];
      assert.ok(records.some(record=>record.id===id),'each request belongs to a persisted notification');
    }
    return records;
  }
  async function checkOrdering(scenario) {
    await setScenario(orderingRoot,scenario);
    const before=(await state()).monitor.lastStartedAtUtc;
    await orderingApp.browser.$('.source-actions .primary-button').click();
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking && current.monitor.lastStartedAtUtc!==before;},'ordering check complete');
  }
  async function startOrdering() {
    orderingApp=await launchApp(orderingRoot);
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking && current.monitor.lastSuccessfulCheckUtc!==null;},'ordering baseline complete');
  }
  try {
    await startOrdering();
    assert.equal((await state()).counts.notificationHistory,0);
    assert.equal((await state()).counts.trackedGiveaways,3);
    await checkOrdering('orderFirst');
    const first=await history();
    const firstTitles=titles(first);
    const firstRequests=await requestTitles();
    assert.equal(first.length,6);
    for(const [source,prefix] of [['giveeClub','Givee'],['gamesForFarm','Farm']]) {
      assert.deepEqual(titles(first.filter(record=>record.source===source)),['A','B','C'].map(letter=>`Order ${prefix} ${letter}`));
      assert.deepEqual(firstRequests.filter(title=>title?.includes(prefix)),['C','B','A'].map(letter=>`Order ${prefix} ${letter}`));
    }
    await assertOrder(firstTitles,firstRequests);
    assert.equal((await state()).counts.trackedGiveaways,9);
    await orderingApp.stop();orderingApp=null;
    await startOrdering();
    assert.deepEqual(await assertOrder(firstTitles,firstRequests),first);
    await checkOrdering('orderSecond');
    const second=await history();
    assert.deepEqual(new Set(titles(second.slice(0,2))),new Set(['Order Givee D','Order Farm D']));
    assert.deepEqual(second.slice(2),first,'each newly completed batch is above old history');
    const secondRequests=await requestTitles();
    assert.deepEqual(secondRequests.slice(0,6),firstRequests);
    assert.deepEqual(new Set(secondRequests.slice(6)),new Set(['Order Givee D','Order Farm D']));
    await assertOrder(titles(second),secondRequests);
    assert.equal((await state()).counts.trackedGiveaways,11);
    await checkOrdering('orderSecond');
    assert.deepEqual(await assertOrder(titles(second),secondRequests),second);
    await orderingApp.stop();orderingApp=null;
    await startOrdering();
    assert.deepEqual(await assertOrder(titles(second),secondRequests),second);
    await fs.writeFile(path.join(orderingReport,'notification-order.json'),JSON.stringify({
      firstHistory:first,secondHistory:second,requests:await requests(),
      evidence:'Per-source application request order from the isolated notification stub; independent completion order across sources is not publication chronology.',
    },null,2)+'\n');
  } finally {
    try {if(orderingApp) await orderingApp.stop();}
    finally {await preserveProfile(orderingRoot,orderingReport);}
  }
},{timeout:180_000});

test('FreeSteamKeys uses the API parser, persists its toggle, reports failures and opens each new Steam giveaway once',async()=>{
  if(app) {await app.stop();app=null;}
  const sourceRoot=await createProfile();
  const sourceReport=path.join(report,'free-steam-keys');
  await fs.mkdir(sourceReport);
  let sourceApp;
  const invoke=command=>sourceApp.browser.execute(name=>window.__TAURI_INTERNALS__.invoke(name),command);
  const state=()=>invoke('get_storage_snapshot');
  const history=()=>invoke('get_notification_history');
  const sourceRow=()=>sourceApp.browser.$('[data-source="freeSteamKeys"] .source-row');
  async function start() {
    sourceApp=await launchApp(sourceRoot);
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.monitor.lastSuccessfulCheckUtc!==null;},'FreeSteamKeys profile baseline');
  }
  async function sourceCheck() {
    const before=(await state()).monitor.lastStartedAtUtc;
    const button=sourceApp.browser.$('.source-actions .primary-button');
    await button.waitForEnabled();await button.click();
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.monitor.lastStartedAtUtc!==before;},'FreeSteamKeys check complete');
    await button.waitForEnabled();
  }
  try {
    await start();
    assert.equal((await state()).settings.freeSteamKeysEnabled,true);
    assert.match(await sourceRow().getText(),/FreeSteamKeys/);
    assert.equal(await sourceRow().getAttribute('aria-checked'),'true');
    await sourceRow().click();
    await waitUntil(async()=>!(await state()).settings.freeSteamKeysEnabled,'FreeSteamKeys disabled');
    await sourceApp.stop();sourceApp=null;
    await start();
    assert.equal((await state()).settings.freeSteamKeysEnabled,false);
    await setScenario(sourceRoot,'freeSteamKeysFailure');
    await sourceCheck();
    assert.deepEqual((await state()).monitor.sourceFailures,[],'disabled FreeSteamKeys is not fetched');
    await sourceRow().click();
    await waitUntil(async()=>(await state()).settings.freeSteamKeysEnabled,'FreeSteamKeys enabled');
    await sourceCheck();
    const failed=(await state()).monitor.sourceFailures;
    assert.equal(failed[0].source,'freeSteamKeys');
    assert.deepEqual(failed[0].reason,{code:'http',status:503});
    await waitUntil(async()=>(await sourceApp.browser.$('[data-source="freeSteamKeys"] .source-phase').getText())==='Error','FreeSteamKeys failure shown');
    await setScenario(sourceRoot,'freeSteamKeysGiveaway');
    await sourceCheck();
    const records=await history();
    assert.deepEqual(records.map(record=>record.title),['Sorcerer Adventure','One Gun Guy']);
    assert.ok(records.every(record=>record.source==='freeSteamKeys'&&record.store==='steam'));
    assert.deepEqual((await state()).monitor.sourceFailures,[]);
    await waitUntil(async()=>(await readEvents(sourceRoot)).filter(event=>event.kind==='notification').length===2,'FreeSteamKeys notifications');
    await sourceCheck();
    assert.equal((await history()).length,2);
    assert.equal((await readEvents(sourceRoot)).filter(event=>event.kind==='notification').length,2);
    await sourceApp.browser.$('.history-item:first-child .history-open').click();
    await waitUntil(async()=>(await readEvents(sourceRoot)).some(event=>event.kind==='openUrl'),'FreeSteamKeys link opened');
    assert.equal((await readEvents(sourceRoot)).filter(event=>event.kind==='openUrl').at(-1).url,'https://www.freesteamkeys.com/open/sorcerer-adventure');
    await sourceApp.browser.saveScreenshot(path.join(sourceReport,'history.png'));
    await sourceApp.stop();sourceApp=null;
    await start();
    assert.equal((await state()).settings.freeSteamKeysEnabled,true);
    assert.equal((await history()).length,2);
    assert.equal((await readEvents(sourceRoot)).filter(event=>event.kind==='notification').length,2,'restart does not repeat notifications');
    await fs.writeFile(path.join(sourceReport,'result.json'),JSON.stringify({records,events:await readEvents(sourceRoot)},null,2)+'\n');
  } catch(error) {
    if(sourceApp) await sourceApp.browser.saveScreenshot(path.join(sourceReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(sourceApp) await sourceApp.stop();}
    finally {await preserveProfile(sourceRoot,sourceReport);}
  }
},{timeout:150_000});

test('GamerPower starts enabled and displays provider attribution at 960 px',async()=>{
  const gamerPowerRoot=await createProfile();
  const gamerPowerReport=path.join(report,'gamerpower-source');
  await fs.mkdir(gamerPowerReport);
  let gamerPowerApp;
  const invoke=(command,args={})=>gamerPowerApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  const statusOf=snapshot=>snapshot.monitor.sourceStates.find(item=>item.source==='gamerPower');
  async function checkGamerPower() {
    const previous=statusOf(await state());
    const started=await invoke('check_now');
    assert.deepEqual([...started.startedSources,...started.alreadyRunningSources],['gamerPower']);
    await waitUntil(async()=>{
      const current=await state();
      const status=statusOf(current);
      return !current.monitor.isChecking&&status?.phase==='ok'&&status.lastCompletedAtUtc!==previous?.lastCompletedAtUtc;
    },'GamerPower feed checked successfully');
  }
  try {
    gamerPowerApp=await launchApp(gamerPowerRoot);
    const browser=gamerPowerApp.browser;
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.monitor.lastSuccessfulCheckUtc!==null;},'GamerPower profile initial baseline');
    const before=(await state()).settings;
    const row=browser.$('[data-source="gamerPower"] .source-row');
    assert.equal(before.gamerPowerEnabled,true);
    assert.equal(before.sourceCheckIntervals.gamerPower,60);
    assert.equal(await row.getAttribute('aria-checked'),'true');
    const rect=await browser.getWindowRect();
    const inner=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
    const chromeWidth=rect.width-inner.width;
    const chromeHeight=rect.height-inner.height;

    await invoke('update_settings',{settings:{...before,freeSteamKeysEnabled:false,giveeClubEnabled:false,gamesForFarmEnabled:false,zerosEnabled:false,steamDbEnabled:false,fanaticalEnabled:false}});
    await checkGamerPower();
    assert.equal((await state()).counts.notificationHistory,0);
    await setScenario(gamerPowerRoot,'gamerPowerGiveaways');
    await checkGamerPower();
    const records=await invoke('get_notification_history');
    assert.equal(records.length,2);
    assert.ok(records.every(record=>record.source==='gamerPower'&&record.detectedSources.includes('gamerPower')));
    assert.ok(records.every(record=>new URL(record.url).hostname==='www.gamerpower.com'));
    await waitUntil(()=>browser.execute(()=>document.querySelectorAll('.history-item').length===2),'two GamerPower cards displayed');
    const historyDetails=await browser.execute(()=>Object.fromEntries([...document.querySelectorAll('.history-item')].map(row=>[
      row.querySelector('strong').textContent,row.querySelector('small').textContent,
    ])));
    assert.deepEqual(historyDetails,{
      'GamerPower fixture game':'Steam · GamerPower · Giveaway',
      'GamerPower Epic fixture':'Epic Games · GamerPower · Giveaway',
    });
    await checkGamerPower();
    assert.equal((await invoke('get_notification_history')).length,2);
    for(const [width,height] of [[1100,740],[960,600]]) {
      await browser.setWindowRect(rect.x,rect.y,width+chromeWidth,height+chromeHeight);
      await waitUntil(()=>browser.execute(({width,height})=>innerWidth===width&&innerHeight===height,{width,height}),`${width} × ${height} client area`);
      await row.scrollIntoView({block:'nearest'});
      await waitUntil(()=>browser.execute(()=>document.querySelector('[data-source="gamerPower"] .source-row')?.getAttribute('aria-checked')==='true'),'GamerPower row enabled');
      await browser.saveScreenshot(path.join(gamerPowerReport,`en-${width}x${height}-history.png`));
      await browser.$('.header-button').click();
      await waitUntil(()=>browser.execute(()=>{
        const interval=document.querySelector('#settings-panel-sources:not([hidden]) [data-source-setting="gamerPower"] #check-interval-gamerPower');
        return interval instanceof HTMLInputElement&&interval.getClientRects().length>0&&!interval.disabled;
      }),`GamerPower settings ready at ${width} px`);
      const settings=await browser.execute(()=>{
        const source=document.querySelector('#settings-panel-sources:not([hidden]) [data-source-setting="gamerPower"]');
        source.scrollIntoView({block:'end'});
        const credit=source.querySelector('a');
        const bounds=credit?.getBoundingClientRect();
        const viewport=document.querySelector('.settings-content').getBoundingClientRect();
        return {href:credit?.href,text:credit?.textContent.trim(),target:credit?.target,
          interval:source.querySelector('#check-interval-gamerPower')?.value,
          checked:source.querySelector('#source-enabled-gamerPower')?.checked,
          visible:bounds&&bounds.top>=viewport.top-1&&bounds.bottom<=viewport.bottom+1};
      });
      assert.equal(settings.interval,'60');
      assert.equal(settings.checked,true);
      assert.equal(settings.href,'https://www.gamerpower.com/');
      assert.match(settings.text,/GamerPower\.com/);
      assert.equal(settings.target,'_blank');
      assert.equal(settings.visible,true,JSON.stringify(settings));
      await browser.saveScreenshot(path.join(gamerPowerReport,`en-${width}x${height}-source-settings.png`));
      if(width===960) {
        await browser.execute(()=>{
          const interval=document.querySelector('#settings-panel-sources:not([hidden]) [data-source-setting="gamerPower"] #check-interval-gamerPower');
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(interval,'65');
          interval.dispatchEvent(new Event('input',{bubbles:true}));
        });
        await waitUntil(()=>browser.execute(()=>{
          const interval=document.querySelector('#settings-panel-sources:not([hidden]) #check-interval-gamerPower');
          const save=document.querySelector('.settings-dialog .dialog-actions button.primary-button');
          return interval?.value==='65'&&save instanceof HTMLButtonElement&&!save.disabled;
        }),'GamerPower interval edit is ready to save');
        await browser.execute(()=>document.querySelector('.settings-dialog .dialog-actions button.primary-button').click());
      } else {
        await browser.execute(()=>document.querySelector('.settings-dialog .dialog-actions button.secondary-button').click());
      }
      await waitUntil(()=>browser.execute(()=>document.querySelector('.settings-dialog')===null),'GamerPower settings closed');
    }
    const saved=(await state()).settings;
    assert.deepEqual(saved.sourceCheckIntervals,{...before.sourceCheckIntervals,gamerPower:65});
  } catch(error) {
    if(gamerPowerApp) await gamerPowerApp.browser.saveScreenshot(path.join(gamerPowerReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(gamerPowerApp) await gamerPowerApp.stop();}
    finally {await preserveProfile(gamerPowerRoot,gamerPowerReport);}
  }
},{timeout:120_000});

test('Epic Games Store and SteamDB load verified offers',async()=>{
  const offersRoot=await createProfile();
  const offersReport=path.join(report,'epic-steam-sources');
  await fs.mkdir(offersReport);
  let offersApp;
  const invoke=(command,args={})=>offersApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  const click=selector=>offersApp.browser.execute(selector=>document.querySelector(selector)?.click(),selector);
  const sourceIds=['epicGamesStore','steamDb'];
  async function checkScenario(scenario) {
    await setScenario(offersRoot,scenario);
    const before=(await state()).monitor.sourceStates;
    const result=await invoke('check_now');
    assert.deepEqual(new Set([...result.startedSources,...result.alreadyRunningSources]),new Set(sourceIds));
    await waitUntil(async()=>{
      const current=(await state()).monitor;
      return !current.isChecking&&sourceIds.every(source=>current.sourceStates.some(item=>item.source===source&&item.phase==='ok'&&item.lastCompletedAtUtc!==before.find(previous=>previous.source===source)?.lastCompletedAtUtc));
    },`both store sources checked successfully in ${scenario}`);
  }
  try {
    offersApp=await launchApp(offersRoot);
    const browser=offersApp.browser;
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.monitor.lastSuccessfulCheckUtc!==null;},'store sources profile initial baseline');
    const before=(await state()).settings;
    assert.equal(before.epicGamesStoreEnabled,false);
    assert.equal(before.epicGamesCountry,null);
    assert.equal(before.steamDbEnabled,true);
    await invoke('update_settings',{settings:{...before,freeSteamKeysEnabled:false,giveeClubEnabled:false,gamesForFarmEnabled:false,
      zerosEnabled:false,gamerPowerEnabled:false,steamDbEnabled:false,fanaticalEnabled:false}});

    await click('[data-source="epicGamesStore"] .source-row');
    await waitUntil(()=>browser.execute(()=>document.activeElement?.id==='epic-games-country'),'required country receives focus from Epic toggle');
    await click('#source-enabled-epicGamesStore');
    await waitUntil(()=>browser.execute(()=>document.querySelector('#epic-games-country')?.getAttribute('aria-invalid')==='true'&&document.querySelector('.settings-dialog .primary-button')?.disabled),'missing country prevents save');
    await click('#epic-games-country');
    await waitUntil(()=>browser.execute(()=>document.querySelector('[role="option"][data-value="US"]')!==null),'country options displayed');
    await click('[role="option"][data-value="US"]');
    await click('#source-enabled-steamDb');
    await waitUntil(()=>browser.execute(()=>{
      const save=document.querySelector('.settings-dialog .primary-button');
      return save&&!save.disabled&&document.querySelector('#epic-games-country')?.dataset.value==='US'&&document.querySelector('#source-enabled-steamDb')?.checked;
    }),'store settings ready to save');
    await click('.settings-dialog .primary-button');
    await waitUntil(()=>browser.execute(()=>document.querySelector('.settings-dialog')===null),'store settings saved');
    const saved=(await state()).settings;
    assert.equal(saved.epicGamesStoreEnabled,true);
    assert.equal(saved.epicGamesCountry,'US');
    assert.equal(saved.steamDbEnabled,true);
    assert.equal(saved.sourceCheckIntervals.epicGamesStore,60);
    assert.equal(saved.sourceCheckIntervals.steamDb,60);

    await checkScenario('baseline');
    assert.equal((await state()).counts.notificationHistory,0);
    await checkScenario('epicGamesStoreGiveaways');
    await checkScenario('steamDbGiveaways');
    const records=await invoke('get_notification_history');
    assert.equal(records.length,2);
    const epic=records.find(record=>record.title==='Bread and Fred');
    const steam=records.find(record=>record.title==='Hexologic');
    assert.equal(epic?.store,'epicGames');
    assert.equal(epic?.url,'https://store.epicgames.com/p/bread-and-fred-1db362');
    assert.ok(epic?.detectedSources.includes('epicGamesStore'));
    assert.ok(Date.parse(epic.expiresAtUtc)>Date.now());
    assert.equal(steam?.store,'steam');
    assert.equal(steam?.url,'https://store.steampowered.com/app/785890/');
    assert.ok(steam?.detectedSources.includes('steamDb'));
    await waitUntil(()=>browser.execute(()=>[...document.querySelectorAll('.history-item')].some(row=>row.querySelector('strong')?.textContent==='Bread and Fred'&&row.querySelector('.history-expiry')?.textContent.startsWith('Until '))),'Epic history shows localized deadline');
    await checkScenario('steamDbGiveaways');
    assert.equal((await state()).counts.notificationHistory,2);

    for(const [width,height] of [[1100,740],[960,600]]) {
      await setClientSize(browser,width,height);
      await browser.execute(()=>document.querySelector('[data-source="steamDb"]').scrollIntoView({block:'end'}));
      await browser.saveScreenshot(path.join(offersReport,`en-${width}x${height}-history.png`));
      await click('.header-button');
      await waitUntil(()=>browser.execute(()=>document.querySelector('#settings-panel-sources:not([hidden]) #epic-games-country')?.dataset.value==='US'),'stored Epic country visible');
      await browser.execute(()=>document.querySelector('[data-source-setting="steamDb"]').scrollIntoView({block:'end'}));
      await browser.saveScreenshot(path.join(offersReport,`en-${width}x${height}-source-settings.png`));
      await click('.settings-dialog .dialog-actions .secondary-button');
      await waitUntil(()=>browser.execute(()=>document.querySelector('.settings-dialog')===null),'settings closed after the screenshot');
    }
  } catch(error) {
    if(offersApp) await offersApp.browser.saveScreenshot(path.join(offersReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(offersApp) await offersApp.stop();}
    finally {await preserveProfile(offersRoot,offersReport);}
  }
},{timeout:150_000});

test('three Epic giveaway sources produce one toast that opens the official offer',async()=>{
  const overlapRoot=await createProfile();
  const overlapReport=path.join(report,'epic-overlap');
  await fs.mkdir(overlapReport);
  let overlapApp;
  const sources=['giveeClub','gamerPower','epicGamesStore'];
  const officialUrl='https://store.epicgames.com/p/strange-antiquities';
  const invoke=(command,args={})=>overlapApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const notifications=async()=> (await readEvents(overlapRoot)).filter(event=>event.kind==='notification');
  async function waitForSources() {
    await waitUntil(async()=>{
      const {monitor}=await snapshot(overlapApp);
      return !monitor.isChecking&&sources.every(source=>monitor.sourceStates.some(state=>state.source===source&&state.phase==='ok'));
    },'all three Epic offer sources checked');
  }
  try {
    overlapApp=await launchApp(overlapRoot);
    const {browser}=overlapApp;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(overlapApp);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'initial silent baseline');
    const {settings}=await snapshot(overlapApp);
    await invoke('update_settings',{settings:{...settings,languageCode:'ru',freeSteamKeysEnabled:false,
      gamesForFarmEnabled:false,zerosEnabled:false,steamDbEnabled:false,giveeClubEnabled:true,
      gamerPowerEnabled:true,epicGamesStoreEnabled:true,epicGamesCountry:'US'}});
    await waitForSources();
    assert.deepEqual(await notifications(),[]);

    await setScenario(overlapRoot,'epicStoreOverlap');
    await check(overlapApp);
    await waitForSources();
    await waitUntil(async()=>{
      const records=await invoke('get_notification_history');
      return records.some(record=>record.originSource==='epicGamesStore'&&record.deliveryState==='delivered');
    },'official Epic promotion delivered');
    const toasts=await notifications();
    assert.equal(toasts.length,1,JSON.stringify(toasts));
    const [toast]=toasts;
    const history=await invoke('get_notification_history');
    assert.equal(history.length,1);
    assert.equal(history[0].title,'Strange Antiquities');
    assert.equal(history[0].url,officialUrl);
    assert.equal(history[0].originSource,'epicGamesStore');
    assert.deepEqual(new Set(history[0].detectedSources),new Set(sources));
    assert.equal(history[0].expiresAtUtc,'2099-01-01T00:00:00Z');
    assert.equal(toast.title,'Новая раздача: Strange Antiquities');
    assert.equal(toast.activation,'giveaway-scout://notification/'+history[0].id);

    await waitUntil(()=>browser.execute(()=>{
      const rows=document.querySelectorAll('.history-item');
      return rows.length===1&&rows[0].querySelector('strong')?.textContent==='Strange Antiquities'
        &&rows[0].querySelector('.history-item-main small')?.textContent.trim()==='Epic Games Store · Раздача'
        &&rows[0].querySelector('.history-expiry')?.textContent.startsWith('До ');
    }),'single localized Epic history card');
    for (const width of [960,760]) {
      await setClientSize(browser,width,600);
      await browser.saveScreenshot(path.join(overlapReport,`ru-${width}x600-history.png`));
    }
    await invoke('activate_ui_test_notification',{activationUrl:toast.activation});
    assert.deepEqual((await readEvents(overlapRoot)).filter(event=>event.kind==='openUrl').map(event=>event.url),[officialUrl]);
    assert.equal((await snapshot(overlapApp)).counts.unreadNotifications,0);

    await check(overlapApp);
    await waitForSources();
    assert.equal((await invoke('get_notification_history')).length,1);
    assert.equal((await notifications()).length,1);
    await fs.writeFile(path.join(overlapReport,'result.json'),JSON.stringify({
      toast,record:history[0],events:await readEvents(overlapRoot),
    },null,2)+'\n');
  } catch(error) {
    if(overlapApp) await overlapApp.browser.saveScreenshot(path.join(overlapReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(overlapApp) await overlapApp.stop();}
    finally {await preserveProfile(overlapRoot,overlapReport);}
  }
},{timeout:120_000});

test('main header only opens settings while real checks and history remain usable',async()=>{
  const headerRoot=await createProfile();
  const headerReport=path.join(report,'main-header');
  await fs.mkdir(headerReport);
  let headerApp;
  try {
    headerApp=await launchApp(headerRoot);
    const {browser}=headerApp;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(headerApp);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'main header profile initial baseline');
    await setScenario(headerRoot,'newGiveaway');
    await check(headerApp);
    const historyAction=()=>browser.$('.history-item.unread .history-open');
    await historyAction().waitForDisplayed();
    assert.match(await historyAction().getText(),/E2E new Steam game/);
    assert.equal((await snapshot(headerApp)).counts.notificationHistory,1);
    for(const language of ['en','ru']) {
      const {settings}=await snapshot(headerApp);
      await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...settings,languageCode:language});
      await waitUntil(()=>browser.execute(expected=>document.documentElement.lang===expected,language),'main header language '+language);
      for(const [width,height] of [[1100,740],[960,600]]) {
        await setClientSize(browser,width,height);
        assert.equal(await browser.execute(()=>document.documentElement.scrollWidth>innerWidth),false);
        assert.deepEqual(await browser.$$('.status-actions button').map(button=>button.getText()),[language==='ru'?'Настройки':'Settings']);
        const sources=await browser.execute(()=>[...document.querySelectorAll('.source-row strong')].map(element=>element.textContent));
        assert.deepEqual(sources,['SteamDB','FreeSteamKeys','GamerPower','Givee Club','Games for Farm','Zeros','Fanatical','Epic Games Store']);
        assert.equal(await browser.$('.source-actions .primary-button').isEnabled(),true);
        assert.equal(await historyAction().isDisplayed(),true);
        await browser.saveScreenshot(path.join(headerReport,`${language}-${width}x${height}-main.png`));
        await browser.$('.status-actions .header-button').click();
        await selectSettingsSection(browser,'sources');
        assert.equal(await browser.$$('[role="tab"][data-settings-section]').length,6);
        await browser.$('.settings-footer .dialog-actions .secondary-button').click();
        await browser.$('.settings-dialog').waitForExist({reverse:true});
      }
    }
    await historyAction().click();
    await waitUntil(async()=>(await snapshot(headerApp)).counts.unreadNotifications===0,'opened history entry is marked as read');
    assert.deepEqual((await readEvents(headerRoot)).filter(event=>event.kind==='openUrl').map(event=>event.url),['https://givee.club/event/900003']);
    assert.equal((await snapshot(headerApp)).counts.notificationHistory,1);
  } catch(error) {
    if(headerApp) await headerApp.browser.saveScreenshot(path.join(headerReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(headerApp) await headerApp.stop();}
    finally {await preserveProfile(headerRoot,headerReport);}
  }
},{timeout:120_000});

test('native source display order supports mouse dragging and survives restart',async()=>{
  const orderRoot=await createProfile();
  const orderReport=path.join(report,'source-display-order');
  await fs.mkdir(orderReport);
  const defaultOrder=['steamDb','freeSteamKeys','gamerPower','giveeClub','gamesForFarm','zeros','fanatical','epicGamesStore'];
  const movedOrder=[...defaultOrder.slice(1),defaultOrder[0]];
  let orderApp;
  let browser;
  const mainOrder=()=>browser.$$('.source-list [data-source]').map(row=>row.getAttribute('data-source'));
  const settingsOrder=()=>browser.$$('#settings-panel-sources [data-source-setting]').map(row=>row.getAttribute('data-source-setting'));
  const editorOrder=()=>browser.$$('[data-testid="source-order-list"] [data-source-order-item]').map(row=>row.getAttribute('data-source-order-item'));
  const editOrder=()=>browser.$('[data-testid="edit-source-order"]');
  const finishOrder=()=>browser.$('[data-testid="finish-source-order"]');
  const orderList=()=>browser.$('[data-testid="source-order-list"]');
  const interval=()=>browser.$('[data-source-setting="steamDb"] #check-interval-steamDb');
  try {
    orderApp=await launchApp(orderRoot);
    browser=orderApp.browser;
    await waitUntil(async()=>(await snapshot(orderApp)).monitor.lastSuccessfulCheckUtc!==null,'source order startup');
    const initial=(await snapshot(orderApp)).settings;
    assert.deepEqual(initial.sourceDisplayOrder,[]);
    assert.equal(initial.steamDbEnabled,true);
    await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...initial,steamDbEnabled:false});

    for(const language of ['en','ru']) {
      const {settings}=await snapshot(orderApp);
      await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...settings,languageCode:language});
      await waitUntil(()=>browser.execute(expected=>document.documentElement.lang===expected,language),'source order language '+language);
      for(const width of [760,960]) {
        const size=`${width}x600`;
        await setClientSize(browser,width,600);
        assert.deepEqual(await mainOrder(),defaultOrder);
        await browser.saveScreenshot(path.join(orderReport,`${language}-${size}-main.png`));
        await browser.$('.header-button').click();
        await selectSettingsSection(browser,'sources');
        assert.deepEqual(await settingsOrder(),defaultOrder);
        assert.equal(await editOrder().getText(),language==='ru'?'Изменить порядок':'Change order');
        await browser.saveScreenshot(path.join(orderReport,`${language}-${size}-settings.png`));
        await editOrder().click();
        await orderList().waitForDisplayed();
        assert.deepEqual(await editorOrder(),defaultOrder);
        assert.equal(await interval().isDisplayed(),false);
        assert.equal(await browser.execute(()=>document.documentElement.scrollWidth>innerWidth),false);
        const actionsFit=await browser.execute(()=>{
          const content=document.querySelector('.settings-content').getBoundingClientRect();
          return Array.from(document.querySelectorAll('.source-order-actions button')).every(button=>{
            const action=button.getBoundingClientRect();
            return action.top>=content.top&&action.bottom<=content.bottom;
          });
        });
        assert.equal(actionsFit,true,'order actions fit without scrolling at '+size+' ('+language+')');
        await browser.saveScreenshot(path.join(orderReport,`${language}-${size}-reorder.png`));
        await finishOrder().click();
        await orderList().waitForDisplayed({reverse:true});
        assert.equal(await browser.$('.settings-footer .dialog-actions .primary-button').isEnabled(),false);
        await saveSettings(browser);
      }
    }

    const before=await snapshot(orderApp);
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'sources');
    assert.equal(await browser.$('#source-enabled-steamDb').isSelected(),false);
    await interval().setValue('47');
    await editOrder().click();
    await orderList().waitForDisplayed();
    const points=await browser.execute(lastSource=>{
      const handle=document.querySelector('[data-source-order-item="steamDb"] [data-testid="source-order-handle"]');
      const lastRow=document.querySelector(`[data-source-order-item="${lastSource}"]`);
      const source=handle.getBoundingClientRect(),target=lastRow.getBoundingClientRect();
      const from={x:Math.round(source.left+source.width/2),y:Math.round(source.top+source.height/2)};
      const to={x:Math.round(target.left+target.width/2),y:Math.floor(target.bottom-6)};
      return {
        from,to,
        width:innerWidth,height:innerHeight,dpr:devicePixelRatio,
        visible:handle.contains(document.elementFromPoint(from.x,from.y))&&lastRow.contains(document.elementFromPoint(to.x,to.y)),
      };
    },defaultOrder.at(-1));
    assert.equal(points.visible,true,JSON.stringify(points));
    await browser.execute(()=>{
      window.sourceOrderPointerEvents=[];
      for(const type of ['pointerdown','pointermove','pointerup','pointercancel','gotpointercapture','lostpointercapture']){
        window.addEventListener(type,event=>window.sourceOrderPointerEvents.push({
          type,x:event.clientX,y:event.clientY,isTrusted:event.isTrusted,
          source:event.target.closest?.('[data-source-order-item]')?.dataset.sourceOrderItem,
        }),true);
      }
    });
    const helper=path.join(repository,'tests/GiveawayScout.WindowsUi/bin/Debug/net10.0-windows/GiveawayScout.WindowsUi.dll');
    let events;
    try {
      await promisify(execFile)(dotnet,[helper,'--drag-source-order',String(orderApp.child.pid),orderRoot,JSON.stringify(points)],
        {windowsHide:true,timeout:15_000});
    } finally {
      events=await browser.execute(()=>window.sourceOrderPointerEvents);
      await fs.writeFile(path.join(orderReport,'mouse-drag.json'),JSON.stringify({points,events},null,2)+'\n');
    }
    assert.ok(events.some(event=>event.type==='pointerdown'&&event.isTrusted&&event.source==='steamDb'));
    assert.ok(events.some(event=>event.type==='pointerup'&&event.isTrusted));
    await waitUntil(async()=>(await editorOrder()).at(-1)==='steamDb',
      'dragging the first grip below the last source: '+JSON.stringify({points,events}));
    assert.deepEqual(await editorOrder(),movedOrder);
    await finishOrder().click();
    await orderList().waitForDisplayed({reverse:true});
    assert.deepEqual(await settingsOrder(),movedOrder);
    assert.deepEqual(await mainOrder(),defaultOrder);
    assert.equal(await interval().getValue(),'47');
    assert.equal(await browser.$('#source-enabled-steamDb').isSelected(),false);
    assert.deepEqual((await snapshot(orderApp)).settings.sourceDisplayOrder,[]);
    await saveSettings(browser);
    await waitUntil(async()=>(await mainOrder()).at(-1)==='steamDb','saved display order');
    assert.deepEqual(await mainOrder(),movedOrder);
    assert.equal(await browser.$('[data-source="steamDb"] .source-row').getAttribute('aria-checked'),'false');
    const saved=(await snapshot(orderApp)).settings;
    assert.deepEqual(saved.sourceDisplayOrder,movedOrder);
    assert.deepEqual(saved.sourceCheckIntervals,{...before.settings.sourceCheckIntervals,steamDb:47});

    await orderApp.stop();orderApp=null;
    orderApp=await launchApp(orderRoot);
    browser=orderApp.browser;
    await browser.$('.header-button').waitForEnabled();
    const restarted=await snapshot(orderApp);
    assert.deepEqual(restarted.settings.sourceDisplayOrder,movedOrder);
    assert.deepEqual(restarted.settings.sourceCheckIntervals,saved.sourceCheckIntervals);
    assert.equal(restarted.settings.steamDbEnabled,false);
    assert.deepEqual(restarted.monitor.sourceStates.map(state=>state.source),before.monitor.sourceStates.map(state=>state.source));
    assert.deepEqual(await mainOrder(),movedOrder);
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'sources');
    assert.deepEqual(await settingsOrder(),movedOrder);
    assert.equal(await interval().getValue(),'47');
    assert.equal(await browser.$('#source-enabled-steamDb').isSelected(),false);
  } catch(error) {
    if(orderApp) await orderApp.browser.saveScreenshot(path.join(orderReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(orderApp) await orderApp.stop();}
    finally {await preserveProfile(orderRoot,orderReport);}
  }
},{timeout:120_000});

test('cross-source campaigns stay visible after reading and open from the date or card padding',async()=>{
  const campaignRoot=await createProfile();
  const campaignReport=path.join(report,'cross-source-history');
  await fs.mkdir(campaignReport);
  let campaignApp;
  const invoke=(command,args={})=>campaignApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  const history=()=>invoke('get_notification_history');
  const checkCampaign=async()=>{
    await invoke('check_now');
    await waitUntil(async()=>!(await state()).monitor.isChecking,'campaign source checks complete');
  };
  try {
    campaignApp=await launchApp(campaignRoot);
    await waitUntil(async()=>{const snapshot=await state();return !snapshot.monitor.isChecking&&snapshot.monitor.lastSuccessfulCheckUtc;},'campaign baseline');
    const initial=await state();
    await invoke('update_settings',{settings:{...initial.settings,giveeClubEnabled:false}});
    await setScenario(campaignRoot,'crossSourceGiveaway');
    await checkCampaign();
    await campaignApp.browser.$('.history-item').waitForDisplayed();
    const first=(await history())[0];
    assert.equal((await history()).length,1);
    assert.equal(first.originSource,'giveeClub');
    assert.deepEqual(first.detectedSources,['freeSteamKeys']);
    assert.equal(new URL(first.url).hostname,'givee.club');
    assert.ok(new URL(first.url).pathname.endsWith('/event/900003'));
    assert.equal((await state()).settings.giveeClubEnabled,false);
    assert.equal(await campaignApp.browser.$('.history-item small').getText(),'Steam · Givee Club · Giveaway');
    assert.equal(await campaignApp.browser.$('input[type="search"]').isExisting(),false);
    assert.equal(await campaignApp.browser.$('.history-filters, .history-unread-filter, .history-filter-summary, .filter-reset').isExisting(),false);
    assert.equal(await campaignApp.browser.$('.history-card [role="combobox"], .history-card input').isExisting(),false);
    assert.equal(await campaignApp.browser.$('.history-item-title .unread-dot').isExisting(),true);
    assert.equal(await campaignApp.browser.$('.history-item-actions .unread-dot').isExisting(),false);
    const unreadBackground=await campaignApp.browser.execute(()=>getComputedStyle(document.querySelector('.history-item')).backgroundColor);
    const beforeOpen=(await readEvents(campaignRoot)).filter(event=>event.kind==='openUrl').length;
    await campaignApp.browser.$('.history-item .mark-read-button').click();
    await waitUntil(async()=>(await state()).counts.unreadNotifications===0,'one campaign read');
    await campaignApp.browser.$('.history-item .unread-dot').waitForExist({reverse:true});
    assert.equal((await readEvents(campaignRoot)).filter(event=>event.kind==='openUrl').length,beforeOpen);
    await campaignApp.browser.$('.history-item').waitForDisplayed();
    assert.equal((await campaignApp.browser.$$('.history-item')).length,1);
    assert.equal((await campaignApp.browser.$('.history-item').getAttribute('class')).split(/\s+/).includes('unread'),false);
    assert.notEqual(await campaignApp.browser.execute(()=>getComputedStyle(document.querySelector('.history-item')).backgroundColor),unreadBackground);
    const readAt=(await history())[0].readAtUtc;
    assert.ok(readAt);
    const settings=(await state()).settings;
    await invoke('update_settings',{settings:{...settings,giveeClubEnabled:true}});
    await waitUntil(async()=>{const snapshot=await state();return !snapshot.monitor.isChecking&&snapshot.monitor.sourceStates.find(source=>source.source==='giveeClub').phase==='ok';},'Givee immediate check');
    const combined=await history();
    assert.equal(combined.length,1);
    assert.equal(combined[0].title,'E2E new Steam game');
    assert.deepEqual(new Set(combined[0].detectedSources),new Set(['freeSteamKeys','giveeClub']));
    assert.equal(await campaignApp.browser.$('.history-item small').getText(),'Steam · Givee Club · Giveaway');
    assert.equal(combined[0].readAtUtc,readAt);
    assert.equal((await readEvents(campaignRoot)).filter(event=>event.kind==='notification').length,1);
    await clickCardArea(campaignApp.browser,'.history-item time');
    await waitUntil(async()=>(await readEvents(campaignRoot)).filter(event=>event.kind==='openUrl').length===beforeOpen+1,'canonical origin opened');
    const opened=(await readEvents(campaignRoot)).filter(event=>event.kind==='openUrl').at(-1);
    assert.equal(opened.url,combined[0].url);
    await clickCardArea(campaignApp.browser,'.history-item',true);
    await waitUntil(async()=>(await readEvents(campaignRoot)).filter(event=>event.kind==='openUrl').length===beforeOpen+2,'card lower padding opens once');
    assert.equal((await readEvents(campaignRoot)).filter(event=>event.kind==='openUrl').at(-1).url,combined[0].url);
    assert.equal((await history())[0].readAtUtc,readAt,'opening an already read card preserves its original read timestamp');
    await campaignApp.browser.saveScreenshot(path.join(campaignReport,'history.png'));
    const browser=campaignApp.browser;
    await invoke('update_settings',{settings:{...(await state()).settings,languageCode:'ru'}});
    await waitUntil(async()=>await browser.execute(()=>document.documentElement.lang)==='ru','Russian campaign history labels');
    const original=await browser.getWindowRect();
    const inner=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
    const height=600;
    for(const width of [960,760]) {
      await browser.setWindowRect(original.x,original.y,width+original.width-inner.width,height+original.height-inner.height);
      await waitUntil(async()=>await browser.execute(({width,height})=>innerWidth===width&&innerHeight===height,{width,height}),'exact campaign history client size '+width+'x'+height);
      assert.equal(await browser.$('.history-item small').getText(),'Steam · Givee Club · Раздача');
      await browser.saveScreenshot(path.join(campaignReport,`ru-${width}x${height}.png`));
    }
    await fs.writeFile(path.join(campaignReport,'result.json'),JSON.stringify({first,combined,events:await readEvents(campaignRoot)},null,2)+'\n');
  } finally {
    try {if(campaignApp) await campaignApp.stop();}
    finally {await preserveProfile(campaignRoot,campaignReport);}
  }
},{timeout:90_000});

test('a slow source does not delay fast history, manual checks coalesce and cleanup cancels in-flight results',async()=>{
  const monitorRoot=await createProfile();
  const monitorReport=path.join(report,'independent-monitor');
  await fs.mkdir(monitorReport);
  let monitorApp;
  const invoke=(command,args={})=>monitorApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  try {
    monitorApp=await launchApp(monitorRoot);
    await waitUntil(async()=>{const snapshot=await state();return !snapshot.monitor.isChecking&&snapshot.monitor.lastSuccessfulCheckUtc;},'independent baseline');
    await setScenario(monitorRoot,'slowGivee');
    const started=await invoke('check_now');
    assert.deepEqual(started.startedSources,defaultCheckSources);
    const second=await invoke('check_now');
    assert.ok(second.alreadyRunningSources.includes('giveeClub'));
    await waitUntil(async()=>(await state()).counts.notificationHistory===2,'fast FreeSteamKeys history while Givee waits',3_000);
    const during=await state();
    const slow=during.monitor.sourceStates.find(source=>source.source==='giveeClub');
    const fast=during.monitor.sourceStates.find(source=>source.source==='freeSteamKeys');
    assert.equal(slow.phase,'checking');
    assert.equal(slow.nextCheckAtUtc,null,'running source is scheduled after its completion');
    assert.equal(fast.phase,'ok');
    const intervalMs=during.settings.sourceCheckIntervals.freeSteamKeys*60_000;
    assert.ok(Math.abs(Date.parse(fast.nextCheckAtUtc)-Date.parse(fast.lastCompletedAtUtc)-intervalMs)<1_000,'completed source keeps its independent schedule in the backend');
    assert.ok(fast.lastSuccessfulCheckUtc,'source success remains recorded after its UI timestamps are removed');
    await setScenario(monitorRoot,'baseline');
    await invoke('clear_giveaway_data');
    await waitUntil(async()=>{const snapshot=await state();return !snapshot.monitor.isChecking&&snapshot.counts.trackedGiveaways===3;},'silent baseline after cleanup');
    await monitorApp.browser.pause(4_500);
    const cleared=await state();
    assert.equal(cleared.counts.notificationHistory,0);
    assert.equal(cleared.counts.unreadNotifications,0);
    assert.equal(cleared.counts.trackedGiveaways,3,'stale delayed giveaway was not restored');
    assert.equal((await readEvents(monitorRoot)).filter(event=>event.kind==='notification').length,2,'cleanup and delayed result add no delivery');
    await fs.writeFile(path.join(monitorReport,'result.json'),JSON.stringify({started,second,during,cleared},null,2)+'\n');
  } finally {
    try {if(monitorApp) await monitorApp.stop();}
    finally {await preserveProfile(monitorRoot,monitorReport);}
  }
},{timeout:90_000});

async function seedCorrectedHistory(target,profile) {
  const {browser}=target;
  const history=()=>browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_notification_history'));
  await setScenario(profile,'gamesForFarmTurtle');
  await check(target);
  const [first]=await history();
  assert.equal(first.title,'Catch the Turtle');
  assert.equal(first.store,'unknown');
  const markRead=browser.$('.history-item.unread .mark-read-button');
  await markRead.waitForDisplayed();
  await markRead.click();
  await waitUntil(async()=>(await history())[0].readAtUtc,'mark the first notification as read');
  const [read]=await history();
  await setScenario(profile,'gamesForFarmTurtleArchived');
  await check(target);
  assert.deepEqual(await history(),[{...read,store:'steam'}]);
  assert.equal((await readEvents(profile)).filter(event=>event.kind==='notification').length,1);
  await waitUntil(()=>browser.execute(()=>document.querySelector('.history-item small')?.textContent.includes('Steam · Games for Farm')),'corrected store in history');
}

test('native mobile filtering and independent date and time formats',async()=>{
  const profile=await createProfile(), evidence=path.join(report,'display-preferences');
  await fs.mkdir(evidence);
  const results=[];
  let target;
  try {
    target=await launchApp(profile,{epicGamesRegion:'US',cliAvailable:false,installed:true});
    const {browser}=target;
    const state=()=>snapshot(target);
    const notifications=async()=> (await readEvents(profile)).filter(event=>event.kind==='notification');
    const choose=async(id,value)=>{
      const control=browser.$('#'+id);
      await control.scrollIntoView({block:'center'});
      await control.click();
      const option=browser.$('[role="option"][data-value="'+value+'"]');
      await option.waitForDisplayed();
      await option.click();
    };
    await waitUntil(async()=>{const {monitor}=await state();return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc;},'empty baseline');
    assert.equal((await state()).settings.mobileGamesNotificationsEnabled,false);
    // Installer maintenance disables startup when the selected CLI is removed.
    await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),
      {...(await state()).settings,autostartTarget:'cli',startAtLogin:false,startInTray:false});
    await setScenario(profile,'mobileSkipped');
    await check(target);
    assert.equal((await state()).counts.notificationHistory,0);
    assert.equal((await notifications()).length,0);
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'notifications');
    const toggle=browser.$('#notifications-mobile-games');
    await toggle.waitForDisplayed();
    assert.equal(await toggle.isSelected(),false);
    await browser.saveScreenshot(path.join(evidence,'default-off.png'));
    await toggle.click();
    await selectSettingsSection(browser,'application');
    await choose('date-format','ymd');
    await choose('time-format','h12');
    assert.equal(await browser.$('#date-time-preview').getText(),'2026-12-18, 6:05 PM');
    await saveSettings(browser);
    assert.equal((await state()).settings.mobileGamesNotificationsEnabled,true);
    await check(target);
    assert.equal((await state()).counts.notificationHistory,0,'no replay after opt-in');
    await setScenario(profile,'mobileEnabled');
    await check(target);
    await waitUntil(async()=> (await notifications()).length>=2,'mobile and PC notifications');
    await check(target);
    const titles=(await notifications()).map(n=>n.title).sort();
    assert.deepEqual(titles,['New giveaway: Bread and Fred','The Dark Meadow']);
    await waitUntil(()=>browser.execute(()=>document.querySelectorAll('.history-list .history-item-main small').length===2),'two history cards');
    for (const language of ['ru','en']) {
      await browser.$('.header-button').click();
      await selectSettingsSection(browser,'application');
      await browser.$('#settings-panel-application .segmented-control button[lang="'+language+'"]').click();
      await saveSettings(browser);
      await waitUntil(()=>browser.execute(lang=>document.documentElement.lang===lang,language),'interface language');
      const {settings}=await state();
      assert.deepEqual([settings.dateFormat,settings.timeFormat],['ymd','h12']);
      for (const [width,height] of [[760,600],[1100,740]]) {
        await setClientSize(browser,width,height);
        await settledHistoryViewport(browser);
        const prefix=path.join(evidence,language+'-'+width);
        const data=await browser.execute(()=>{
          const times=[...document.querySelectorAll('.history-item time')];
          return {
            caption:[...document.querySelectorAll('.history-item-main')].find(card=>card.querySelector('strong').textContent==='The Dark Meadow')?.querySelector('small').textContent,
            lastCheck:document.querySelector('.status-panel span').textContent,
            times:times.map(t=>t.textContent),
            overflow:times.some(t=>t.scrollWidth>t.clientWidth+1&&t.clientWidth>0),
          };
        });
        assert.equal(data.caption,'Epic Games · Android, iOS · GamerPower · '+(language==='ru'?'Раздача':'Giveaway'));
        const stamp=/\d{4}-\d{2}-\d{2}, \d{1,2}:\d{2} [AP]M$/;
        assert.match(data.lastCheck,stamp);
        assert.equal(data.times.length,3);
        for(const entry of data.times) assert.match(entry,stamp);
        assert.equal(data.overflow,false);
        await browser.saveScreenshot(prefix+'-history.png');
        await browser.$('.header-button').click();
        assert.equal(await browser.$('[data-source="zeros"] .source-row').getAttribute('title'),null);
        for (const section of ['sources','notifications','application']) {
          await selectSettingsSection(browser,section);
          if(section==='sources') {
            await checkCompactSourceCards(browser);
            await browser.execute(()=>document.querySelector('[data-source-setting="fanatical"]').scrollIntoView({block:'center',behavior:'instant'}));
          } else {
            await browser.execute(()=>document.querySelector('.settings-content').scrollTo(0,0));
            const removed=section==='notifications'?'.store-notification-options ~ details':'[aria-labelledby="language-heading"] .setting-hint';
            assert.equal(await browser.$(removed).isExisting(),false);
          }
          const fits=await browser.execute(()=>[...document.querySelectorAll('.settings-panel:not([hidden]) .setting-card-block, .settings-content')].every(el=>el.scrollWidth<=el.clientWidth+1));
          assert.ok(fits,'settings fit '+prefix+' '+section);
          await browser.saveScreenshot(prefix+'-'+section+'.png');
        }
        assert.equal(await browser.$('#date-time-preview').getText(),'2026-12-18, 6:05 PM');
        assert.deepEqual(await browser.execute(()=>Array.from(
          document.querySelectorAll('#settings-panel-application .segmented-control button'),button=>button.lang)),['en','ru']);
        assert.equal(await browser.$('#settings-panel-application button[lang="'+language+'"]').getAttribute('aria-pressed'),'true');
        assert.equal(await browser.$('#autostart-target, #autostart-target-hint').isExisting(),false);
        const startupState=()=>browser.execute(()=>['start-at-login','start-in-tray'].map(id=>{
          const el=document.getElementById(id);
          return {id,disabled:el.matches(':disabled'),checked:el.checked};
        }));
        if(!results.length) {
          assert.equal((await state()).settings.autostartTarget,'cli');
          assert.deepEqual(await startupState(),[
            {id:'start-at-login',disabled:false,checked:false},
            {id:'start-in-tray',disabled:true,checked:false},
          ]);
          await browser.$('#start-at-login').click();
          await browser.execute(()=>document.querySelector('#start-in-tray').scrollIntoView({block:'center',behavior:'instant'}));
          await browser.$('#start-in-tray').click();
        }
        assert.deepEqual(await startupState(),[
          {id:'start-at-login',disabled:false,checked:true},
          {id:'start-in-tray',disabled:false,checked:true},
        ]);
        await browser.execute(()=>document.querySelector('#start-in-tray').scrollIntoView({block:'center',behavior:'instant'}));
        await browser.saveScreenshot(prefix+'-gui-only.png');
        await saveSettings(browser);
        results.push({language,width,...data});
      }
    }
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'sources');
    for (const source of ['zeros','fanatical']) {
      const checkbox=browser.$('#source-enabled-'+source);
      await checkbox.scrollIntoView({block:'center'});
      await checkbox.click();
    }
    await selectSettingsSection(browser,'notifications');
    await browser.$('#notifications-steam').click();
    await saveSettings(browser);
    const saved=(await state()).settings;
    assert.deepEqual([saved.zerosEnabled,saved.fanaticalEnabled,saved.steamNotificationsEnabled],[false,false,false]);
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'application');
    await browser.$('[data-testid="restore-default-settings"]').click();
    await waitUntil(()=>browser.execute(()=>!document.querySelector('#notifications-mobile-games').checked),'mobile default in draft');
    await browser.$('.settings-footer .dialog-actions .secondary-button').click();
    await browser.$('button=Discard changes').click();
    assert.equal((await state()).settings.mobileGamesNotificationsEnabled,true);
    await target.stop();
    target=undefined;
    target=await launchApp(profile,{epicGamesRegion:'US',installed:true});
    const reopened=await state();
    assert.deepEqual([reopened.settings.autostartTarget,reopened.settings.startAtLogin,reopened.settings.startInTray],['gui',true,true]);
    assert.deepEqual([reopened.settings.dateFormat,reopened.settings.timeFormat,reopened.settings.mobileGamesNotificationsEnabled],['ymd','h12',true]);
    assert.equal(reopened.counts.notificationHistory,2);
    assert.equal(reopened.settings.languageCode,'en');
    await target.browser.$('.header-button').click();
    await selectSettingsSection(target.browser,'application');
    assert.equal(await target.browser.$('#settings-panel-application button[lang="en"]').getAttribute('aria-pressed'),'true');
    assert.equal(await target.browser.$('#autostart-target').isExisting(),true,'adding CLI restores the mode selector');
    for(const [width,height] of [[1100,740],[760,600]]) {
      await setClientSize(target.browser,width,height);
      await target.browser.execute(()=>document.querySelector('#autostart-target').scrollIntoView({block:'center',behavior:'instant'}));
      await target.browser.saveScreenshot(path.join(evidence,'en-'+width+'-both.png'));
    }
    await saveSettings(target.browser);
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify({results,titles},null,2)+'\n');
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
},{timeout:150_000});

test('native DLC notifications and history',async()=>{
  const profile=await createProfile(), evidence=path.join(report,'dlc');
  await fs.mkdir(evidence);
  let target;
  try {
    target=await launchApp(profile);
    const {browser}=target;
    const state=()=>snapshot(target);
    const notifications=async()=> (await readEvents(profile)).filter(event=>event.kind==='notification');
    const openNotifications=async()=>{
      await browser.$('.header-button').click();
      await selectSettingsSection(browser,'notifications');
      const toggle=browser.$('#notifications-dlc');
      await toggle.scrollIntoView({block:'center'});
      return toggle;
    };
    await waitUntil(async()=>{const {monitor}=await state();return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc;},'empty baseline');
    assert.equal((await state()).settings.dlcNotificationsEnabled,false);
    const toggle=await openNotifications();
    assert.equal(await toggle.isSelected(),false);
    await browser.saveScreenshot(path.join(evidence,'default-off.png'));
    await toggle.click();
    assert.equal(await browser.$('#notifications-mobile-games').isSelected(),false);
    await saveSettings(browser);
    assert.equal((await state()).settings.dlcNotificationsEnabled,true);
    await check(target);
    assert.equal((await state()).counts.notificationHistory,0,'empty DLC feed before the promotion');
    await setScenario(profile,'dlcGiveaway');
    await check(target);
    await waitUntil(async()=> (await notifications()).length>0,'DLC notification');
    await check(target);
    assert.equal((await notifications()).length,1,'no duplicate after another check');
    assert.equal((await state()).counts.notificationHistory,1);
    const layouts=[];
    const card=browser.$('.history-item');
    await card.waitForDisplayed();
    assert.equal(await card.$('strong').getText(),'Cosmetic Pack');

    for (const language of ['en','ru']) {
      if(language==='ru') {
        await browser.$('.header-button').click();
        await selectSettingsSection(browser,'application');
        await browser.$('#settings-panel-application button[lang="ru"]').click();
        await saveSettings(browser);
        await waitUntil(()=>browser.execute(()=>document.documentElement.lang==='ru'),'Russian language');
      }
      for(const [width,height] of [[1100,740],[760,600]]) {
        await setClientSize(browser,width,height);
        await settledHistoryViewport(browser);
        const prefix=path.join(evidence,language+'-'+width);
        assert.equal(await card.$('small').getText(),'Steam · DLC · GamerPower · '+(language==='ru'?'Раздача':'Giveaway'));
        await browser.saveScreenshot(prefix+'-history.png');
        const option=await openNotifications();
        assert.equal(await option.isSelected(),true);
        assert.equal(await browser.$('#notifications-dlc + span strong').getText(),
          language==='ru'?'Дополнения (DLC)':'Downloadable content (DLC)');
        const fits=await browser.execute(()=>{
          const panel=document.querySelector('.settings-content').getBoundingClientRect();
          return ['notifications-mobile-games','notifications-dlc'].every(id=>{
            const label=document.getElementById(id).closest('label');
            const rect=label.getBoundingClientRect();
            return rect.top>=panel.top-1 && rect.bottom<=panel.bottom+1 && label.scrollWidth<=label.clientWidth+1;
          });
        });
        assert.ok(fits,'mobile and DLC cards fit '+prefix);
        await browser.saveScreenshot(prefix+'-settings.png');
        layouts.push({language,width,height,fits});
        await saveSettings(browser);
      }
    }
    await target.stop();
    target=undefined;
    target=await launchApp(profile);
    const reopened=await state();
    assert.equal(reopened.settings.dlcNotificationsEnabled,true);
    assert.equal(reopened.settings.mobileGamesNotificationsEnabled,false);
    const next=target.browser;
    await next.$('.header-button').click();
    await selectSettingsSection(next,'notifications');
    const disable=next.$('#notifications-dlc');
    await disable.scrollIntoView({block:'center'});
    await disable.click();
    await saveSettings(next);
    await check(target);
    assert.equal((await state()).settings.dlcNotificationsEnabled,false);
    assert.equal((await state()).counts.notificationHistory,1,'disabling DLC keeps existing history');
    assert.equal(await next.$('.history-item small').getText(),'Steam · DLC · GamerPower · Раздача');
    const toasts=await notifications();
    assert.equal(toasts.length,1);
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify({
      layouts,toasts,enabledAfterRestart:reopened.settings.dlcNotificationsEnabled,
      historyAfterDisabling:(await state()).counts.notificationHistory,
    },null,2)+'\n');
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
},{timeout:120_000});

// Exercise the production history reader without relying on live store promotions.
// Only write fixtures after the UI test process has released its isolated profile.
async function seedClosedHistory(profile,write) {
  const {DatabaseSync}=await import('node:sqlite');
  const filename=path.join(profile,'data','giveaway-scout.db');
  assert.ok((await fs.lstat(filename)).isFile());
  const db=new DatabaseSync(filename);
  try {
    db.exec('BEGIN');
    write(db);
    db.exec('COMMIT');
  } finally {db.close();}
}

async function seedSteamPackageHistory(profile) {
  await seedClosedHistory(profile,db=>db.exec(`
      INSERT INTO notification_history(id,tracking_key,source,kind,title,url,received_at_utc,store)
        VALUES ('dd17aba4-fdef-4110-ba98-3f242553c022','GamerPower:222621','gamerPower','giveaway',
          'Train Simulator Classic','https://store.steampowered.com/app/222621/','2026-12-17T18:00:00Z','steam');
      INSERT INTO campaigns(id,anchor_history_id,title,url,kind,store,origin_source,expires_at_utc)
        SELECT 'steam-package',id,title,url,kind,store,source,'2027-01-04T18:00:00Z' FROM notification_history;
      INSERT INTO notification_campaigns(notification_id,campaign_id)
        SELECT id,'steam-package' FROM notification_history;
      INSERT INTO campaign_members(tracking_key,campaign_id,source,source_id,url,title,kind,store,is_dlc)
        SELECT tracking_key,'steam-package',source,'222621',url,'The Holiday Express',kind,store,1 FROM notification_history;
      INSERT INTO steam_package_offers(campaign_id,package_id,started_at,app_id,parent_id,country,claim_page_title,game_allowed)
        VALUES ('steam-package',1998885,1797530400,222621,24010,'RU','The Holiday Express',1);
    `));
}

async function switchHistoryToRussian(browser) {
  await browser.$('.header-button').click();
  await selectSettingsSection(browser,'application');
  await browser.$('#settings-panel-application button[lang="ru"]').click();
  await saveSettings(browser);
  await waitUntil(()=>browser.execute(()=>document.documentElement.lang==='ru'),'Russian language');
}

test('native Steam package history and independent store countries',async()=>{
  const profile=await createProfile(), evidence=path.join(report,'steam-packages');
  await fs.mkdir(evidence);
  let target;
  try {
    target=await launchApp(profile,{epicGamesRegion:'DE'});
    const state=()=>snapshot(target);
    await waitUntil(async()=>{const {monitor}=await state();return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc;},'empty Steam package baseline');
    assert.equal((await state()).counts.notificationHistory,0);
    const setup=target.browser;
    await setup.$('.header-button').click();
    await selectSettingsSection(setup,'sources');
    const steamDb=setup.$('#source-enabled-steamDb');
    assert.equal(await steamDb.isSelected(),true);
    await steamDb.click();
    const steam=setup.$('#steam-country');
    assert.equal(await steam.isEnabled(),true);
    await steam.click();
    const option=setup.$('[role="option"][data-value="RU"]');
    await option.scrollIntoView({block:'center'});
    await option.click();
    assert.equal(await steam.getAttribute('data-value'),'RU');
    assert.equal(await setup.$('#epic-games-country').getAttribute('data-value'),'DE');
    await saveSettings(setup);
    await target.stop();
    target=null;
    await seedSteamPackageHistory(profile);
    target=await launchApp(profile,{epicGamesRegion:'DE'});
    const {browser}=target;
    const {settings}=await state();
    assert.equal(settings.steamDbEnabled,false);
    assert.equal(settings.dlcNotificationsEnabled,false);
    assert.equal(settings.epicGamesCountry,'DE');
    assert.equal(settings.steamCountry,'RU');
    const layouts=[];
    for (const language of ['en','ru']) {
      if(language==='ru') await switchHistoryToRussian(browser);
      for (const [width,height] of [[1100,740],[760,600]]) {
        await setClientSize(browser,width,height);
        const card=browser.$('.history-item');
        await card.waitForDisplayed();
        await settledHistoryViewport(browser);
        assert.equal(await card.$('strong').getText(),'Train Simulator Classic');
        assert.equal(await card.$('.history-claim-page').getText(),
          language==='ru'?'Получить на странице The Holiday Express':'Claim on the page for The Holiday Express');
        assert.doesNotMatch(await card.$('small:not(.history-claim-page)').getText(),/DLC/);
        assert.equal(await card.$('.history-expiry').getAttribute('datetime'),'2027-01-04T18:00:00Z');
        const prefix=path.join(evidence,language+'-'+width);
        await browser.saveScreenshot(prefix+'-history.png');
        await browser.$('.header-button').click();
        await selectSettingsSection(browser,'sources');
        assert.equal(await browser.$('#steam-country').getAttribute('data-value'),'RU');
        assert.equal(await browser.$('#epic-games-country').getAttribute('data-value'),'DE');
        await browser.saveScreenshot(prefix+'-settings.png');
        await browser.$('#steam-country').click();
        await browser.$('[role="listbox"]').waitForDisplayed();
        await browser.saveScreenshot(prefix+'-choices.png');
        await browser.keys('Escape');
        await browser.$('[role="listbox"]').waitForExist({reverse:true});
        await saveSettings(browser);
        layouts.push({language,width,height});
      }
    }
    await browser.$('.history-claim-page').click();
    await waitUntil(async()=> (await readEvents(profile)).some(event=>event.kind==='openUrl'),'DLC page opened');
    const urls=(await readEvents(profile)).filter(event=>event.kind==='openUrl').map(event=>event.url);
    assert.deepEqual(urls,['https://store.steampowered.com/app/222621/']);
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify({layouts,urls},null,2)+'\n');
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
},{timeout:120_000});

// Two delivered wrappers predate deduplication. The archived Romanian offer
// identifies their shared promotion but cannot establish availability in Russia.
function seedDemonicMahjong(db) {
  const product='https://store.epicgames.com/p/demonic-mahjong-b2778d';
  const offer='d5241c76f178492ea1540fce45616757:74af9838712c44f7a8c3fd70a42b8acb:1797868800';
  const listings=[
    {
      source:'giveeClub',name:'Givee Club',sourceId:'event/1551',identity:'givee:event:1551',
      url:'https://givee.club/event/1551',seen:'2026-12-21T17:07:10Z',id:'f157872d-0cc0-4281-a810-13b54702474f',
    },{
      source:'gamerPower',name:'GamerPower',sourceId:'3902',identity:'gamerPower:demonic-mahjong-epic-games-giveaway',
      url:'https://www.gamerpower.com/open/demonic-mahjong-epic-games-giveaway',seen:'2026-12-22T02:03:18Z',
      id:'a56dc568-107d-46c1-8756-da75d67a9a94',title:'Demonic Mahjong (Epic Games) Giveaway',
    },{
      source:'epicGamesStore',name:'Epic Games Store',sourceId:offer,identity:'epicGamesStore:'+offer,
      url:product,seen:'2026-12-21T16:01:00Z',country:'RO',end:'2026-12-22T16:00:00Z',
    },
  ];
  for(const {source,name,sourceId,identity,url,seen,title='Demonic Mahjong',id=null,country=null,end=null} of listings) {
    const key=source[0].toUpperCase()+source.slice(1)+':'+sourceId;
    db.prepare('INSERT INTO tracked_giveaways(tracking_key,source,source_id,title,first_seen_utc) VALUES (?,?,?,?,?)')
      .run(key,source,sourceId,title,seen);
    db.prepare(`INSERT INTO campaigns(id,identity,anchor_history_id,title,url,kind,store,origin_source,origin_name,
      direct_metadata,epic_country,expires_at_utc) VALUES (?,?,?,'Demonic Mahjong',?,'giveaway','epicGames',?,?,1,?,?)`)
      .run(key,identity,id,url,source,name,country,end);
    db.prepare(`INSERT INTO campaign_members(tracking_key,campaign_id,source,source_id,url,title,kind,store)
      VALUES (?,?,?,?,?,?,'giveaway','epicGames')`).run(key,key,source,sourceId,url,title);
    if(!id) continue;
    db.prepare(`INSERT INTO notification_history(id,tracking_key,source,kind,title,url,received_at_utc,store,delivery_state)
      VALUES (?,?,?,'giveaway','Demonic Mahjong',?,?,'epicGames','delivered')`).run(id,key,source,url,seen);
    db.prepare('INSERT INTO notification_campaigns(notification_id,campaign_id) VALUES (?,?)').run(id,key);
    db.prepare('INSERT INTO redirect_cache(original_url,resolved_url,updated_at_utc) VALUES (?,?,?)').run(url,product,seen);
  }
}

test('native Demonic Mahjong history after reopening',async()=>{
  const profile=await createProfile(), evidence=path.join(report,'epic-history');
  await fs.mkdir(evidence);
  let target;
  try {
    target=await launchApp(profile,{epicGamesRegion:'RU'});
    await waitUntil(async()=>{const {monitor}=await snapshot(target);return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc;},'empty Epic history baseline');
    assert.equal((await snapshot(target)).counts.notificationHistory,0);
    await target.stop();
    target=null;
    await seedClosedHistory(profile,seedDemonicMahjong);
    target=await launchApp(profile,{epicGamesRegion:'RU'});
    const {browser}=target;
    const {counts,settings}=await snapshot(target);
    assert.equal(settings.epicGamesCountry,'RU');
    assert.equal(settings.epicGamesStoreEnabled,true);
    assert.equal(counts.notificationHistory,1);
    assert.equal(counts.unreadNotifications,1);
    const records=await browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_notification_history'));
    assert.equal(records.length,1);
    assert.equal(records[0].id,'f157872d-0cc0-4281-a810-13b54702474f');
    assert.equal(records[0].deliveryState,'delivered');
    assert.equal(records[0].deliveryAttempts,1);
    assert.equal(records[0].originSource,'giveeClub');
    assert.equal(records[0].url,'https://givee.club/event/1551');
    assert.deepEqual(records[0].detectedSources,['giveeClub','gamerPower']);
    const layouts=[];
    for (const language of ['en','ru']) {
      if(language==='ru') await switchHistoryToRussian(browser);
      for (const [width,height] of [[1100,740],[760,600]]) {
        await setClientSize(browser,width,height);
        const card=browser.$('.history-item.unread');
        await card.waitForDisplayed();
        await settledHistoryViewport(browser);
        assert.equal(await browser.$$('.history-item').length,1);
        assert.equal(await card.$('strong').getText(),'Demonic Mahjong');
        const caption=await card.$('small').getText();
        assert.equal(caption,'Epic Games · Givee Club · '+(language==='ru'?'Раздача':'Giveaway'));
        assert.equal(await card.$('.history-item-actions time').getAttribute('datetime'),'2026-12-21T17:07:10Z');
        assert.equal(await card.$('.history-expiry').isExisting(),false);
        assert.equal(await card.$('.mark-read-button').isDisplayed(),true);
        await browser.saveScreenshot(path.join(evidence,language+'-'+width+'-history.png'));
        layouts.push({language,width,height,caption});
      }
    }
    const notifications=(await readEvents(profile)).filter(event=>event.kind==='notification');
    assert.equal(notifications.length,0);
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify({counts,records,layouts,notifications},null,2)+'\n');
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
},{timeout:120_000});

test('native saved data and download progress use decimal sizes in both languages',async()=>{
  const profile=await createProfile(),evidence=path.join(report,'data-sizes');
  await fs.mkdir(evidence);
  const measurements=[];
  let target;
  try {
    target=await launchApp(profile);
    const {browser}=target;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(target);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'saved data after initial checks');
    await seedCorrectedHistory(target,profile);
    for(const language of ['ru','en']) {
      const {settings}=await snapshot(target);
      await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...settings,languageCode:language});
      await waitUntil(()=>browser.execute(lang=>document.documentElement.lang===lang,language),'data sizes language '+language);
      const ru=language==='ru';
      for(const total of ['known','unknown']) {
        await fs.writeFile(path.join(profile,'update-banner-fixture'),'download-'+total);
        const progress=(ru?'Скачивание: 1,5 МБ':'Downloading: 1.5 MB')
          +(total==='known'?(ru?' / 9,9 МБ':' / 9.9 MB'):'');
        await waitUntil(()=>browser.execute(text=>document.querySelector('.update-banner-message span')?.textContent===text,progress),progress);
        const update=await browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_update_state'));
        assert.equal(update.candidate.token,'layout-only-no-install');
        assert.equal(update.downloadedBytes,1_500_000);
        assert.equal(update.totalBytes,total==='known'?9_900_000:null);
        for(const [width,height] of [[1100,740],[760,600]]) {
          await setClientSize(browser,width,height);
          const prefix=path.join(evidence,`${language}-${width}x${height}-${total}`);
          const banner=await browser.execute(()=>{
            const span=document.querySelector('.update-banner-message span');
            const box=span.getBoundingClientRect();
            return {text:span.textContent,visible:box.top>=0&&box.bottom<=innerHeight&&box.left>=0
              &&box.right<=document.querySelector('.update-banner-action').getBoundingClientRect().left
              &&span.scrollWidth<=span.clientWidth};
          });
          assert.equal(banner.text,progress);
          assert.ok(banner.visible,JSON.stringify(banner));
          await browser.saveScreenshot(prefix+'-banner.png');
          await browser.$('.header-button').click();
          await selectSettingsSection(browser,'updatesData');
          await browser.$('.update-notes').waitForExist();
          await browser.execute(()=>document.querySelector('.app-updates > [role="status"]').scrollIntoView({block:'center',behavior:'instant'}));
          const {dataSizeBytes}=await snapshot(target);
          assert.ok(dataSizeBytes>0);
          const power=[1,1e3,1e6,1e9].findLastIndex(scale=>scale<=dataSizeBytes);
          const unit=(ru?['Б','КБ','МБ','ГБ']:['B','KB','MB','GB'])[power];
          const saved=(dataSizeBytes/1000**power).toLocaleString(ru?'ru-RU':'en-US',{maximumFractionDigits:1})+' '+unit;
          await waitUntil(()=>browser.execute(size=>document.querySelector('.data-summary span').textContent.startsWith(size+' · '),saved),'saved size '+saved);
          const panel=await browser.execute(()=>{
            const area=document.querySelector('.settings-content').getBoundingClientRect();
            const status=document.querySelector('.app-updates > [role="status"]');
            const summary=document.querySelector('.data-summary span');
            const visible=[status,summary].every(node=>{
              const rect=node.getBoundingClientRect();
              return rect.top>=area.top&&rect.bottom<=area.bottom&&rect.left>=area.left&&rect.right<=area.right
                &&node.scrollWidth<=node.clientWidth;
            });
            return {visible,progress:status.textContent,summary:summary.textContent};
          });
          assert.equal(panel.progress,progress);
          assert.ok(panel.visible,JSON.stringify(panel));
          await browser.saveScreenshot(prefix+'-settings.png');
          measurements.push({language,width,height,total,dataSizeBytes,banner,panel});
          await saveSettings(browser);
        }
      }
    }
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify(measurements,null,2)+'\n');
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
},{timeout:120_000});

test('native WebView2 layout keeps source and history controls reachable at original and minimum sizes with an update banner',async()=>{
  const layoutRoot=await createProfile();
  const layoutReport=path.join(report,'native-layout');
  await fs.mkdir(layoutReport);
  const measurements=[];
  let layoutApp;
  const invoke=(command,args={})=>layoutApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  try {
    layoutApp=await launchApp(layoutRoot);
    await waitUntil(async()=>{const snapshot=await state();return !snapshot.monitor.isChecking&&snapshot.monitor.lastSuccessfulCheckUtc;},'layout baseline');
    assert.equal((await state()).settings.zerosEnabled,true);
    await setScenario(layoutRoot,'orderSecond');
    await invoke('check_now');
    await waitUntil(async()=>{const snapshot=await state();return !snapshot.monitor.isChecking&&snapshot.counts.notificationHistory>0;},'layout history from real source fixtures');
    await layoutApp.browser.$('.history-item:first-child').waitForDisplayed();
    // Display-only Rust fixture through the real IPC in this validated profile.
    // The actual update service stays in development mode with no pending package.
    await fs.writeFile(path.join(layoutRoot,'update-banner-fixture'),'native layout only\n');
    const update=await invoke('get_update_state');
    assert.equal(update.mode,'enabled');
    assert.equal(update.candidate.token,'layout-only-no-install');
    await layoutApp.browser.$('.update-banner').waitForDisplayed();
    const originalRect=await layoutApp.browser.getWindowRect();
    const originalInner=await layoutApp.browser.execute(()=>({width:innerWidth,height:innerHeight}));
    const chromeWidth=originalRect.width-originalInner.width;
    const chromeHeight=originalRect.height-originalInner.height;
    for(const language of ['en','ru']) {
      const settings=(await state()).settings;
      await invoke('update_settings',{settings:{...settings,languageCode:language}});
      await waitUntil(async()=>await layoutApp.browser.execute(()=>document.documentElement.lang)===language,'native layout language '+language);
      for(const [width,height] of [[1100,740],[960,600],[760,600]]) {
        await layoutApp.browser.setWindowRect(originalRect.x,originalRect.y,width+chromeWidth,height+chromeHeight);
        await waitUntil(async()=>await layoutApp.browser.execute(({width,height})=>innerWidth===width&&innerHeight===height,{width,height}),'exact native client size '+width+'x'+height);
        const geometry=await layoutApp.browser.execute(()=>{
          const bounds=element=>{const rect=element.getBoundingClientRect();return{top:rect.top,bottom:rect.bottom,left:rect.left,right:rect.right,width:rect.width,height:rect.height};};
          const controls=['.update-banner','.status-panel','.source-actions','.history-toolbar','.update-banner-action','.update-banner-dismiss'].map(selector=>({selector,...bounds(document.querySelector(selector))}));
          const sourceList=document.querySelector('.source-list');sourceList.scrollTop=sourceList.scrollHeight;
          const lastSource=bounds(sourceList.lastElementChild.querySelector('.source-row'));
          const sourceBounds=bounds(sourceList);
          const historyList=document.querySelector('.history-list');historyList.scrollTop=historyList.scrollHeight;
          const lastHistory=bounds(historyList.lastElementChild);
          const historyBounds=bounds(historyList);
          const measurement={language:document.documentElement.lang,width:innerWidth,height:innerHeight,devicePixelRatio,
            pageScroll:document.documentElement.scrollHeight>innerHeight,horizontalScroll:document.documentElement.scrollWidth>innerWidth,
            sourceNames:[...document.querySelectorAll('.source-row strong')].map(element=>element.textContent),
            controls,lastSource,sourceBounds,lastHistory,historyBounds,historyHeight:historyList.clientHeight};
          sourceList.scrollTop=0;historyList.scrollTop=0;
          return measurement;
        });
        const {visible}=await settledHistoryViewport(layoutApp.browser);
        geometry.historyRows=visible.map(({position,top,bottom})=>({position,top,bottom}));
        measurements.push(geometry);
        await fs.writeFile(path.join(layoutReport,'bounds.json'),JSON.stringify({banner:'display-only Rust fixture through real IPC; real WebView2 and OS window resizing',measurements},null,2)+'\n');
        await layoutApp.browser.saveScreenshot(path.join(layoutReport,language+'-'+width+'x'+height+'.png'));
        assert.ok(visible.length>=2,'expected adjacent history cards: '+JSON.stringify(geometry));
        for(let index=1;index<visible.length;index++) {
          assert.ok(visible[index-1].bottom<=visible[index].top,'overlapping history cards: '+JSON.stringify(geometry));
        }
        assert.equal(geometry.width,width);
        assert.equal(geometry.height,height);
        assert.equal(geometry.pageScroll,false,JSON.stringify(geometry));
        assert.equal(geometry.horizontalScroll,false,JSON.stringify(geometry));
        assert.deepEqual(geometry.sourceNames,['SteamDB','FreeSteamKeys','GamerPower','Givee Club','Games for Farm','Zeros','Fanatical','Epic Games Store']);
        assert.ok(geometry.controls.every(rect=>rect.top>=0&&rect.bottom<=geometry.height&&rect.left>=0&&rect.right<=geometry.width),JSON.stringify(geometry));
        assert.ok(geometry.controls[0].bottom<=geometry.controls[1].top,JSON.stringify(geometry));
        assert.ok(geometry.controls[4].right<=geometry.controls[5].left,JSON.stringify(geometry));
        assert.ok(geometry.controls[5].width<=40,JSON.stringify(geometry));
        const dismiss=layoutApp.browser.$('.update-banner-dismiss');
        assert.equal(await dismiss.getAttribute('aria-label'),language==='ru'?'Скрыть уведомление':'Dismiss update notification');
        assert.equal(await dismiss.getAttribute('title'),language==='ru'?'Скрыть уведомление':'Dismiss update notification');
        assert.ok(geometry.lastSource.top>=geometry.sourceBounds.top&&geometry.lastSource.bottom<=geometry.sourceBounds.bottom+1,JSON.stringify(geometry));
        assert.ok(geometry.lastHistory.bottom<=geometry.historyBounds.bottom+1,JSON.stringify(geometry));
        assert.ok(geometry.historyHeight>=80,JSON.stringify(geometry));
        assert.equal(await layoutApp.browser.$('.source-actions .primary-button').isEnabled(),true);
        assert.equal(await layoutApp.browser.$('.sources-card .test-notification-button').isExisting(),false);
        await layoutApp.browser.$('.header-button').click();await selectSettingsSection(layoutApp.browser,'updatesData');
        await layoutApp.browser.$('.update-notes').waitForDisplayed();
        const notes = await layoutApp.browser.execute(() => {
          const panel = document.querySelector('.update-notes');
          return {
            heading: panel.querySelector('h1')?.textContent,
            code: panel.querySelector('li code')?.textContent,
            scrolls: panel.scrollHeight > panel.clientHeight,
            buttonDisplay: getComputedStyle(panel, '::-webkit-scrollbar-button').display,
          };
        });
        assert.equal(notes.heading,'Giveaway Scout 2.0.0');
        assert.equal(notes.code,'check');
        assert.equal(notes.scrolls,true);
        assert.equal(notes.buttonDisplay,'none');
        await layoutApp.browser.saveScreenshot(path.join(layoutReport,language+'-'+width+'x'+height+'-updates-settings.png'));
        if(width!==760) {
          await layoutApp.browser.$('.update-candidate .primary-button').click();
          const confirmation=layoutApp.browser.$('dialog.update-confirmation[open]');
          await confirmation.waitForDisplayed();
          assert.match(await confirmation.getText(),/2\.0\.0/);
          assert.equal(await layoutApp.browser.execute(() => document.activeElement.matches('[data-update-install-cancel]')),true);
          await layoutApp.browser.saveScreenshot(path.join(layoutReport,language+'-'+width+'x'+height+'-update-confirmation.png'));
          await confirmation.$('[data-update-install-cancel]').click();
          await confirmation.waitForExist({reverse:true});
          assert.equal((await invoke('get_update_state')).phase,'available');
          assert.equal(await layoutApp.browser.$('#settings-panel-updatesData').isDisplayed(),true);
        }
        await layoutApp.browser.$('.settings-footer .dialog-actions .secondary-button').click();
        await layoutApp.browser.$('[role="dialog"]').waitForExist({reverse:true});
      }
    }
    await layoutApp.browser.$('.header-button').click();await selectSettingsSection(layoutApp.browser,'updatesData');
    const automaticChecks=layoutApp.browser.$('#automatic-update-checks');
    assert.equal(await automaticChecks.isSelected(),true);
    await automaticChecks.click();
    assert.equal((await state()).settings.automaticUpdateChecks,true,'native settings draft is not saved immediately');
    await layoutApp.browser.$('.dialog-actions .primary-button').click();
    await layoutApp.browser.$('[role="dialog"]').waitForExist({reverse:true});
    assert.equal((await state()).settings.automaticUpdateChecks,false);
    await layoutApp.browser.$('.update-banner-dismiss').click();
    await layoutApp.browser.$('.update-banner').waitForExist({reverse:true});
    assert.equal((await invoke('get_update_state')).bannerDismissed,true);
    await layoutApp.browser.$('.header-button').click();await selectSettingsSection(layoutApp.browser,'updatesData');
    const notesHeading=layoutApp.browser.$('.update-notes h1');
    await notesHeading.waitForDisplayed();
    assert.equal(await notesHeading.getText(),'Giveaway Scout 2.0.0');
    assert.equal(await layoutApp.browser.$('.update-candidate .primary-button').isEnabled(),true);
    await layoutApp.browser.saveScreenshot(path.join(layoutReport,'ru-dismissed-updates-settings.png'));
    await layoutApp.stop();layoutApp=null;
    layoutApp=await launchApp(layoutRoot);
    await layoutApp.browser.$('.header-button').waitForEnabled();
    assert.equal((await state()).settings.automaticUpdateChecks,false,'automatic checks preference survives a native restart');
    assert.equal((await invoke('get_update_state')).bannerDismissed,true,'version dismissal survives a native restart');
    assert.equal(await layoutApp.browser.$('.update-banner').isExisting(),false);
    await layoutApp.browser.$('.header-button').click();await selectSettingsSection(layoutApp.browser,'updatesData');
    assert.equal(await layoutApp.browser.$('#automatic-update-checks').isSelected(),false);
    assert.equal(await layoutApp.browser.$('.update-candidate').isDisplayed(),true);
    await layoutApp.browser.saveScreenshot(path.join(layoutReport,'ru-restarted-updates-settings.png'));
    assert.equal((await readEvents(layoutRoot)).some(event=>event.kind==='openUrl'),false,'layout test opens no external URLs');
  } catch(error) {
    if(layoutApp) await layoutApp.browser.saveScreenshot(path.join(layoutReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(layoutApp) await layoutApp.stop();}
    finally {await preserveProfile(layoutRoot,layoutReport);}
  }
},{timeout:120_000});

test('polished native layout and one localized Games for Farm error work in both languages',async()=>{
  const polishRoot=await createProfile(),polishReport=path.join(report,'ui-polish');
  await fs.mkdir(polishReport);
  let polish;
  const invoke=(command,args={})=>polish.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  const measurements=[];
  try {
    polish=await launchApp(polishRoot);
    await waitUntil(async()=>{const s=await state();return !s.monitor.isChecking&&s.monitor.lastSuccessfulCheckUtc;},'polish baseline');
    await setScenario(polishRoot,'orderSecond');
    await invoke('check_now');
    await waitUntil(async()=>{const s=await state();return !s.monitor.isChecking&&s.counts.notificationHistory>0;},'polish history');
    await setScenario(polishRoot,'gamesForFarmFailure');
    await invoke('check_now');
    await waitUntil(async()=>{const s=await state();return !s.monitor.isChecking&&s.monitor.sourceStates.some(source=>source.source==='gamesForFarm'&&source.lastError);},'GFF failure');
    await fs.writeFile(path.join(polishRoot,'update-banner-fixture'),'native polish only\n');
    await invoke('get_update_state');
    await polish.browser.$('.update-banner').waitForDisplayed();
    const original=await polish.browser.getWindowRect();
    const inner=await polish.browser.execute(()=>({width:innerWidth,height:innerHeight}));
    for(const language of ['en','ru']) {
      const current=await state();
      await invoke('update_settings',{settings:{...current.settings,languageCode:language}});
      await waitUntil(async()=>await polish.browser.execute(()=>document.documentElement.lang)===language,'polish language');
      for(const [width,height] of [[1100,740],[760,600]]) {
        await polish.browser.setWindowRect(original.x,original.y,width+original.width-inner.width,height+original.height-inner.height);
        const details=polish.browser.$('[data-source="gamesForFarm"] .source-details');
        await details.scrollIntoView({block:'center'});
        if(await details.getAttribute('open')===null) await details.$('summary').click();
        const text=await details.$('.setting-error').getText();
        assert.equal(text,language==='ru'?'Ошибка соединения с источником.':'Connection to the source failed.');
        assert.equal(await details.$$('p').length,1);
        assert.equal(await details.$('.source-diagnostic').isExisting(),false);
        assert.equal(await polish.browser.execute(()=>document.body.textContent.includes('connection reset by peer')),false);
        const failure=(await state()).monitor.sourceStates.find(source=>source.source==='gamesForFarm').lastError;
        assert.match(failure.message,/https:\/\/give\.gamesforfarm\.com\//);
        assert.match(failure.message,/connection reset by peer \(os error 10054\)/);
        const geometry=await polish.browser.execute(()=>{
          const list=document.querySelector('.source-list'),actions=document.querySelector('.source-actions'),history=document.querySelector('.history-list');
          const rect=element=>{const r=element.getBoundingClientRect();return {left:r.left,top:r.top,right:r.right,bottom:r.bottom};};
          const scrollbar=element=>{
            // WebDriver's synthetic pointer move does not clear native scrollbar hover.
            const neutral=element.cloneNode(false);
            neutral.removeAttribute('id');
            Object.assign(neutral.style,{position:'fixed',left:'-1000px',top:'0',width:'100px',height:'100px',overflow:'scroll'});
            const content=document.createElement('div');
            content.style.height='200px';
            neutral.append(content);
            element.after(neutral);
            try {
              return {
                thumb:getComputedStyle(neutral,'::-webkit-scrollbar-thumb').backgroundColor,
                width:getComputedStyle(element,'::-webkit-scrollbar').width,
                arrows:getComputedStyle(element,'::-webkit-scrollbar-button').display,
              };
            } finally { neutral.remove(); }
          };
          const first=document.querySelector('.history-item-layout');
          const markers=[...document.querySelectorAll('.history-item')].map(item=>{
            const dot=item.querySelector('.unread-dot'),title=item.querySelector('.history-item-title strong');
            return {unread:item.classList.contains('unread'),dotInTitle:Boolean(item.querySelector('.history-item-title .unread-dot')),
              marker:dot?rect(dot):null,title:rect(title),borders:['Top','Right','Bottom','Left'].map(side=>getComputedStyle(item)['border'+side+'Width'])};
          });
          const sourceWidth=document.querySelector('.sources-card').getBoundingClientRect().width,historyWidth=document.querySelector('.history-card').getBoundingClientRect().width;
          const font=selector=>parseFloat(getComputedStyle(document.querySelector(selector)).fontSize);
          return {width:innerWidth,height:innerHeight,language:document.documentElement.lang,gap:rect(actions).top-rect(list).bottom,sourceScroll:scrollbar(list),historyScroll:scrollbar(history),main:rect(first.querySelector('.history-open')),side:rect(first.querySelector('.history-item-actions')),sourceShare:sourceWidth/(sourceWidth+historyWidth),sourceListBorders:['Top','Right','Bottom','Left'].map(side=>parseFloat(getComputedStyle(list)['border'+side+'Width'])),fonts:{sourceTitle:font('.source-row strong'),sourceMetadata:font('.source-row div > span'),sourceStatus:font('.source-phase'),historyTitle:font('.history-item strong'),historyMetadata:font('.history-item small'),historyDate:font('.history-item time')},mainTestButton:document.querySelector('.sources-card .test-notification-button')!==null,sourceTimes:document.querySelectorAll('.source-list time').length,searchFields:document.querySelectorAll('input[type="search"]').length,historyFilterControls:document.querySelectorAll('.history-filters, .history-unread-filter, .history-filter-summary, .filter-reset, .history-card [role="combobox"], .history-card input').length,historyCount:document.querySelectorAll('.history-item').length,markers,intervals:[...document.querySelectorAll('.source-list .source-interval')].map(element=>element.textContent),phases:[...document.querySelectorAll('.source-list .source-phase')].map(element=>element.textContent),overflow:document.documentElement.scrollWidth>innerWidth||document.documentElement.scrollHeight>innerHeight};
        });
        measurements.push(geometry);
        assert.ok(geometry.gap>=12,JSON.stringify(geometry));
        assert.deepEqual(geometry.sourceScroll,geometry.historyScroll);
        assert.equal(geometry.sourceScroll.arrows,'none');
        assert.equal(geometry.overflow,false,JSON.stringify(geometry));
        assert.equal(geometry.mainTestButton,false);
        assert.ok(geometry.sourceListBorders.every(width=>width===0),JSON.stringify(geometry));
        for(const [name,font] of Object.entries(geometry.fonts)) assert.ok(font>=(name.endsWith('Title')?14:12),`${name}: ${font}px`);
        assert.equal(geometry.sourceTimes,0);
        assert.equal(geometry.searchFields,0);
        assert.equal(geometry.historyFilterControls,0);
        assert.equal(geometry.historyCount,(await state()).counts.notificationHistory);
        assert.ok(geometry.markers.every(item=>item.unread===item.dotInTitle),JSON.stringify(geometry.markers));
        for(const item of geometry.markers.filter(item=>item.unread)) {
          assert.ok(item.marker.right<=item.title.left-4&&item.title.left-item.marker.right<=12,JSON.stringify(item));
          assert.ok(item.marker.top>=item.title.top&&item.marker.bottom<=item.title.bottom,JSON.stringify(item));
          assert.equal(new Set(item.borders).size,1,'native unread state uses no thicker left stripe');
        }
        assert.equal(geometry.intervals.length,0);
        assert.equal(geometry.phases.length,8);
        assert.ok(geometry.phases.includes(language==='ru'?'Ошибка':'Error'),JSON.stringify(geometry));
        if(width===1100) {
          assert.ok(geometry.sourceShare>=0.28&&geometry.sourceShare<=0.35,JSON.stringify(geometry));
          assert.ok(geometry.side.left>=geometry.main.right-1,JSON.stringify(geometry));
        }
        await polish.browser.saveScreenshot(path.join(polishReport,`${language}-${width}x${height}.png`));
      }
    }
    await setScenario(polishRoot,'baseline');
    await invoke('check_now');
    await waitUntil(async()=>{const s=await state();return !s.monitor.isChecking&&s.monitor.sourceStates.find(source=>source.source==='gamesForFarm').lastError===null;},'GFF recovery');
    await polish.browser.$('[data-source="gamesForFarm"] .source-details').waitForExist({reverse:true});
    const beforeTest=(await readEvents(polishRoot)).filter(event=>event.kind==='notification').length;
    const beforeHistory=(await state()).counts.notificationHistory;
    await polish.browser.$('.header-button').click();
    await selectSettingsSection(polish.browser,'notifications');
    const testButton=polish.browser.$('.notification-test .test-notification-button');
    await testButton.scrollIntoView({block:'center'});
    await testButton.click();
    await polish.browser.$('.notification-test [role="status"]').waitForDisplayed();
    await waitUntil(async()=>(await readEvents(polishRoot)).filter(event=>event.kind==='notification').length===beforeTest+1,'test notification from native settings');
    assert.equal((await readEvents(polishRoot)).filter(event=>event.kind==='notification').at(-1).title,'Тестовое уведомление Giveaway Scout');
    assert.equal((await state()).counts.notificationHistory,beforeHistory,'testing notifications does not add a giveaway to history');
    await polish.browser.keys('Escape');
    await polish.browser.$('[role="dialog"]').waitForExist({reverse:true});
    await fs.writeFile(path.join(polishReport,'geometry.json'),JSON.stringify(measurements,null,2)+'\n');
    assert.equal((await readEvents(polishRoot)).some(event=>event.kind==='openUrl'),false);
  } catch(error) {
    if(polish) await polish.browser.saveScreenshot(path.join(polishReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(polish) await polish.stop();} finally {await preserveProfile(polishRoot,polishReport);}
  }
},{timeout:120_000});

test('real window focus and main-thread database polling cannot deadlock on source completion',async()=>{
  const raceRoot=await createProfile(),raceReport=path.join(report,'attention-storage-regression');
  await fs.mkdir(raceReport);
  let raceApp;
  const invoke=(command,args={})=>raceApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  const rounds=[];
  try {
    raceApp=await launchApp(raceRoot);
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.monitor.lastSuccessfulCheckUtc;},'attention regression silent baseline');
    assert.equal((await state()).counts.notificationHistory,0);
    await setScenario(raceRoot,'newGiveaway');
    for(let round=0;round<3;round++) {
      const token=await armAttentionRace(raceRoot);
      const started=await invoke('check_now');
      assert.deepEqual(started.startedSources,defaultCheckSources);
      // Wait through the profile file, not WebDriver: the historic failure
      // blocks the UI thread. The in-process 20s watchdog exits only this owned
      // test child, leaving no stuck WebView or background process on failure.
      await waitUntil(async()=>{
        if(raceApp.child.exitCode!==null||raceApp.child.signalCode!==null) throw new Error(`Attention regression process exited ${raceApp.child.exitCode}; inspect owned profile events`);
        const events=await readEvents(raceRoot);
        const failure=events.find(event=>event.kind==='attentionRaceFailed'&&event.token===token);
        if(failure) throw new Error(failure.message);
        return events.some(event=>event.kind==='attentionRaceCompleted'&&event.token===token);
      },'real focus response after main-thread storage poll',25_000);
      const events=(await readEvents(raceRoot)).filter(event=>event.token===token);
      assert.deepEqual(events.map(event=>event.kind),[
        'attentionRaceStarted','attentionRaceMainThreadEntered','attentionRaceMainThreadPolled','attentionRaceCompleted',
      ]);
      assert.equal(events[1].backgroundWorker,true,'actual source worker differs from the polling window thread');
      assert.equal(typeof events.at(-1).focused,'boolean');
      await waitUntil(async()=>!(await state()).monitor.isChecking,'all source completions after attention race');
      const current=await state();
      for(const source of started.startedSources) assert.equal(current.monitor.sourceStates.find(status=>status.source===source)?.phase,'ok',source+' completed');
      assert.equal(current.counts.notificationHistory,1);
      assert.equal(current.counts.unreadNotifications,1);
      assert.equal((await invoke('get_notification_history')).length,1);
      assert.equal((await invoke('get_logging_state')).lastError,null);
      rounds.push({token,started,events,snapshot:current});
    }
    assert.equal((await readEvents(raceRoot)).filter(event=>event.kind==='notification').length,1,'source races do not duplicate delivery');
    const queriesBeforeRead=(await readEvents(raceRoot)).filter(event=>event.kind==='attentionWindowQuery').length;
    await raceApp.browser.$('.history-item.unread .mark-read-button').click();
    await raceApp.browser.$('.history-item.unread').waitForExist({reverse:true});
    assert.equal((await state()).counts.unreadNotifications,0);
    const history=await invoke('get_notification_history');
    assert.ok(history[0].readAtUtc,'successful mark-read persists its timestamp');
    const events=await readEvents(raceRoot);
    assert.equal(events.filter(event=>event.kind==='attention').at(-1).unread,0);
    assert.ok(events.filter(event=>event.kind==='attentionWindowQuery').length>queriesBeforeRead,'mark-read also uses the real window focus path');
    assert.equal(events.some(event=>event.kind==='openUrl'),false,'mark-read does not launch a browser');
    await raceApp.browser.$('.header-button').click();
    await raceApp.browser.$('[role="dialog"]').waitForDisplayed();
    await raceApp.browser.keys('Escape');
    await raceApp.browser.$('[role="dialog"]').waitForExist({reverse:true});
    await raceApp.browser.saveScreenshot(path.join(raceReport,'responsive-after-completions.png'));
    await fs.writeFile(path.join(raceReport,'result.json'),JSON.stringify({rounds,history,events},null,2)+'\n');
  } finally {
    try {if(raceApp) await raceApp.stop();}
    finally {await preserveProfile(raceRoot,raceReport);}
  }
},{timeout:120_000});

async function captureSettingsHeadings(browser,language,prefix) {
  const headings={};
  const expectedTail=['zeros','fanatical','epicGamesStore'];
  assert.deepEqual(await browser.execute(()=>[...document.querySelectorAll('.source-entry[data-source]')].slice(-3).map(row=>row.dataset.source)),expectedTail);
  await browser.$('.header-button').click();
  await selectSettingsSection(browser,'sources');
  assert.deepEqual(await browser.execute(()=>[...document.querySelectorAll('[data-source-setting]')].slice(-3).map(row=>row.dataset.sourceSetting)),expectedTail);
  const toggle=browser.$('#source-enabled-fanatical');
  await browser.execute(()=>document.querySelector('[data-source-setting="fanatical"]').scrollIntoView({block:'center',behavior:'instant'}));
  assert.equal(await toggle.isEnabled(),true);
  // This profile deliberately keeps the catalogue off to test indirect cards.
  assert.equal(await toggle.isSelected(),false);
  assert.equal(await browser.$('#check-interval-fanatical').getValue(),'60');
  await checkCompactSourceCards(browser);
  const sourceFits=await browser.execute(()=>{
    const card=document.querySelector('[data-source-setting="fanatical"]');
    const area=card.closest('.settings-content').getBoundingClientRect(),box=card.getBoundingClientRect();
    return box.top>=area.top&&box.bottom<=area.bottom&&card.scrollWidth<=card.clientWidth;
  });
  assert.ok(sourceFits,'Fanatical setting fits the visible panel');
  await browser.saveScreenshot(prefix+'-sources.png');
  if(await browser.execute(()=>innerWidth===760)) {
    const edit=browser.$('[data-testid="edit-source-order"]');
    await edit.scrollIntoView({block:'center'});
    await edit.click();
    await browser.$('.source-order-list').waitForDisplayed();
    const order=await browser.execute(()=>{
      const panel=document.querySelector('.settings-content').getBoundingClientRect();
      const editor=document.querySelector('.source-order-editor');
      const box=editor.getBoundingClientRect();
      return {
        fits:box.top>=panel.top&&box.bottom<=panel.bottom&&editor.scrollWidth<=editor.clientWidth,
        ids:[...editor.querySelectorAll('[data-source-order-item]')].map(row=>row.dataset.sourceOrderItem),
      };
    });
    await browser.saveScreenshot(prefix+'-source-order.png');
    assert.ok(order.fits,JSON.stringify(order));
    assert.deepEqual(order.ids.slice(-3),expectedTail);
    await browser.execute(()=>document.querySelector('[data-source-order-item="fanatical"] [data-order-control="handle"]').focus());
    await browser.keys('ArrowDown');
    await waitUntil(()=>browser.execute(()=>document.querySelector('.source-order-item:last-child').dataset.sourceOrderItem==='fanatical'),'Move Fanatical down');
    await browser.keys('ArrowUp');
    await waitUntil(()=>browser.execute(()=>document.querySelector('.source-order-item:nth-last-child(2)').dataset.sourceOrderItem==='fanatical'),'Restore Fanatical order');
    await browser.$('[data-testid="finish-source-order"]').click();
    assert.equal(await browser.$('.settings-footer .primary-button').isEnabled(),false);
  }
  for(const [section,label] of [
    ['application',language==='ru'?'Язык':'Language'],
    ['updatesData',language==='ru'?'Обновления приложения':'Application updates'],
  ]) {
    await selectSettingsSection(browser,section);
    const geometry=await browser.execute(section=>{
      const panel=document.getElementById('settings-panel-'+section);
      const card=panel.querySelector('.setting-card-block[role="group"]');
      const title=document.getElementById(card.getAttribute('aria-labelledby'));
      const content=panel.closest('.settings-content');
      const box=card.getBoundingClientRect(),heading=title.getBoundingClientRect();
      const viewport=content.getBoundingClientRect();
      return {
        label:title.textContent,inside:card.contains(title)&&heading.top>=viewport.top&&heading.bottom<=viewport.bottom,
        top:heading.top-box.top-card.clientTop,left:heading.left-box.left-card.clientLeft,
        gap:title.nextElementSibling.getBoundingClientRect().top-heading.bottom,
        overflow:content.scrollWidth>content.clientWidth||card.scrollWidth>card.clientWidth,
      };
    },section);
    await browser.saveScreenshot(prefix+'-'+section+'.png');
    assert.equal(geometry.label,label);
    assert.ok(geometry.inside&&!geometry.overflow,JSON.stringify(geometry));
    for (const [key,expected] of Object.entries({top:14,left:16,gap:12})) {
      assert.ok(Math.abs(geometry[key]-expected)<=1,JSON.stringify(geometry));
    }
    headings[section]=geometry;
  }
  await saveSettings(browser);
  return headings;
}

async function captureFanaticalHistory(browser,record,language,prefix) {
  const source=browser.$('[data-source="fanatical"] .source-row');
  await browser.execute(()=>document.querySelector('[data-source="epicGamesStore"]').scrollIntoView({block:'end',behavior:'instant'}));
  assert.equal(await source.getAttribute('aria-checked'),'false');
  assert.equal(await source.$('div > span').getText(),'Steam');
  const viewport=await settledHistoryViewport(browser);
  const row=viewport.visible.find(item=>item.id===record.id);
  assert.ok(row&&row.top>=-1&&row.bottom<=viewport.height+1,'Merged Fanatical card fits inside history');
  const card=await browser.execute(id=>{
    const item=document.querySelector('[data-notification-id="'+id+'"]');
    const list=item.closest('.history-list'),expiry=item.querySelector('.history-expiry');
    return {
      title:item.querySelector('strong').textContent,caption:item.querySelector('small').textContent.trim(),
      expiry:expiry?.dateTime,
      overflow:list.scrollWidth>list.clientWidth||item.scrollWidth>item.clientWidth,
    };
  },record.id);
  await browser.saveScreenshot(prefix+'-fanatical.png');
  assert.equal(card.title,record.title);
  assert.equal(card.caption,'Steam · Fanatical · '+(language==='ru'?'Раздача':'Giveaway'));
  assert.equal(card.expiry,record.expiresAtUtc);
  assert.equal(card.overflow,false);
  return card;
}

async function checkPendingFanatical(evidence) {
  const profile=await createProfile();
  await fs.mkdir(evidence);
  let target;
  try {
    target=await launchApp(profile);
    const {browser}=target;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(target);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'baseline before the indirect listings');
    const history=()=>browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_notification_history'));
    const toasts=async()=>(await readEvents(profile)).filter(event=>event.kind==='notification');
    const {settings}=await snapshot(target);
    assert.ok(settings.fanaticalEnabled&&settings.freeSteamKeysEnabled&&settings.gamerPowerEnabled);
    // Both redirects and the item page resolve, but the catalog does not list the game yet.
    await setScenario(profile,'fanaticalOverlap');
    await check(target);
    assert.deepEqual(await history(),[]);
    assert.deepEqual(await toasts(),[]);
    await browser.saveScreenshot(path.join(evidence,'waiting.png'));
    await setScenario(profile,'fanaticalFailure');
    await check(target);
    assert.deepEqual(await history(),[]);
    assert.deepEqual(await toasts(),[]);
    await setScenario(profile,'fanaticalDirect');
    await check(target);
    await waitUntil(async()=>(await toasts()).length>0,'catalog confirmed the pending campaign');
    const records=await history();
    assert.equal(records.length,1);
    const [confirmed]=records;
    assert.equal(confirmed.originSource,'fanatical');
    assert.deepEqual(new Set(confirmed.detectedSources),new Set(['fanatical','freeSteamKeys','gamerPower']));
    const caption=browser.$('[data-notification-id="'+confirmed.id+'"] small');
    await caption.waitForDisplayed();
    assert.equal(await caption.getText(),'Steam · Fanatical · Giveaway');
    await browser.saveScreenshot(path.join(evidence,'confirmed.png'));
    await setScenario(profile,'fanaticalAll');
    await check(target);
    assert.deepEqual((await history()).map(item=>item.id),[confirmed.id]);
    assert.equal((await toasts()).length,1);
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
}

async function checkDirectFanatical(evidence) {
  const profile=await createProfile();
  await fs.mkdir(evidence);
  let target;
  try {
    target=await launchApp(profile);
    const {browser}=target;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(target);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'baseline with Fanatical enabled');
    const history=()=>browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_notification_history'));
    const toasts=async()=>(await readEvents(profile)).filter(event=>event.kind==='notification');
    const row=browser.$('[data-source="fanatical"] .source-row');
    const initial=(await snapshot(target)).settings;
    assert.equal(initial.fanaticalEnabled,true);
    assert.equal(initial.sourceCheckIntervals.fanatical,60);
    await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),
      {...initial,languageCode:'ru',gamerPowerEnabled:true,freeSteamKeysEnabled:true,fanaticalEnabled:false});
    await waitUntil(()=>browser.execute(()=>document.documentElement.lang==='ru'),'Russian language');
    await setClientSize(browser,760,600);
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'sources');
    await browser.execute(()=>document.querySelector('#source-enabled-fanatical').focus());
    await flaui(target,profile,evidence,'--source-checkbox','fanatical');
    await waitUntil(()=>browser.$('#source-enabled-fanatical').isSelected(),'Space enables Fanatical');
    await browser.$('#check-interval-fanatical').setValue('30');
    await saveSettings(browser);
    const saved=(await snapshot(target)).settings;
    assert.equal(saved.fanaticalEnabled,true);
    assert.equal(saved.sourceCheckIntervals.fanatical,30);
    await waitUntil(async()=>await row.getAttribute('aria-checked')==='true','Fanatical enabled');
    await check(target);
    assert.deepEqual(await history(),[]);
    await setScenario(profile,'fanaticalDirect');
    await check(target);
    await waitUntil(async()=>(await toasts()).length>0,'Fanatical direct notification');
    const [direct]=await history();
    assert.equal(direct.title,"Letter Quest: Grimm's Journey Remastered");
    assert.equal(direct.originSource,'fanatical');
    assert.deepEqual(direct.detectedSources,['fanatical']);
    assert.equal(Date.parse(direct.expiresAtUtc),Date.parse('2099-12-15T14:00:00Z'));
    const caption=browser.$('[data-notification-id="'+direct.id+'"] small');
    await caption.waitForDisplayed();
    assert.equal(await caption.getText(),'Steam · Fanatical · Раздача');
    await row.scrollIntoView({block:'nearest'});
    await browser.saveScreenshot(path.join(evidence,'direct.png'));
    const status=async()=>(await snapshot(target)).monitor.sourceStates.find(source=>source.source==='fanatical');
    const assertInterval=({lastCompletedAtUtc,nextCheckAtUtc},minutes)=>{
      const interval=Date.parse(nextCheckAtUtc)-Date.parse(lastCompletedAtUtc);
      assert.ok(Math.abs(interval-minutes*60_000)<1_000,'Fanatical scheduled after '+minutes+' minutes, got '+interval+' ms');
    };
    const detailsSelector='[data-source="fanatical"] .source-details';
    for(const [scenario,code,en,ru] of [
      ['fanaticalFailure','invalidFeed','The giveaway list could not be recognized.','Не удалось распознать список раздач.'],
      ['fanaticalConnection','connection','Connection to the source failed.','Ошибка соединения с источником.'],
      ['fanaticalTimeout','timeout','The source did not respond in time.','Источник не ответил вовремя.'],
    ]) {
      await setScenario(profile,scenario);
      await check(target);
      await row.$('.phase-error').waitForExist();
      const failed=await status();
      assert.equal(failed.lastError.reason.code,code);
      assertInterval(failed,code==='invalidFeed'?30:5);
      const details=browser.$(detailsSelector);
      await details.waitForExist();
      for(const [language,expected] of [['en',en],['ru',ru]]) {
        await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...saved,languageCode:language});
        await waitUntil(()=>browser.execute(lang=>document.documentElement.lang===lang,language),'Fanatical error language');
        for(const [width,height] of [[1100,740],[760,600]]) {
          await setClientSize(browser,width,height);
          const summary=details.$('summary');
          if(await details.getAttribute('open')!==null) await summary.click();
          await browser.execute(selector=>document.querySelector(selector+' summary').scrollIntoView({block:'end',behavior:'instant'}),detailsSelector);
          await summary.click();
          await waitUntil(async()=>await details.$('.setting-error').getText()===expected,'Fanatical '+code+' in '+language);
          await waitUntil(()=>browser.execute(selector=>{
            const message=document.querySelector(selector+' .setting-error');
            const area=message.closest('.source-list').getBoundingClientRect();
            const box=message.getBoundingClientRect();
            return box.top>=area.top-1&&box.bottom<=area.bottom+1&&message.scrollWidth<=message.clientWidth+1;
          },detailsSelector),'Expanded message fits in the source list');
          await browser.saveScreenshot(path.join(evidence,language+'-'+code+'-'+width+'.png'));
        }
      }
      assert.equal((await toasts()).length,1);
    }
    await setScenario(profile,'fanaticalAll');
    await check(target);
    await row.$('.phase-ok').waitForExist();
    await browser.$(detailsSelector).waitForExist({reverse:true});
    const recovered=await status();
    assert.equal(recovered.lastError,null);
    assertInterval(recovered,30);
    await waitUntil(async()=>(await history())[0]?.detectedSources?.length===3,'Both feeds join the direct record');
    assert.equal(await caption.getText(),'Steam · Fanatical · Раздача');
    const records=await history();
    assert.equal(records.length,1);
    assert.equal(records[0].id,direct.id);
    assert.equal(records[0].originSource,'fanatical');
    assert.deepEqual(new Set(records[0].detectedSources),new Set(['fanatical','freeSteamKeys','gamerPower']));
    assert.equal((await toasts()).length,1);
    await browser.saveScreenshot(path.join(evidence,'all.png'));
    await row.click();
    await waitUntil(async()=>!(await snapshot(target)).settings.fanaticalEnabled,'Fanatical disabled from main window');
    assert.equal((await snapshot(target)).settings.sourceCheckIntervals.fanatical,30);
    assert.equal(await caption.getText(),'Steam · Fanatical · Раздача');
    assert.equal((await toasts()).length,1);
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(profile,evidence);}
  }
}

async function checkSteamPairs(target,profile,evidence) {
  const {browser}=target;
  const settings=(await snapshot(target)).settings;
  assert.equal(settings.steamDbEnabled,false);
  assert.equal(settings.languageCode,'en');
  const history=()=>browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_notification_history'));
  const notifications=async()=>(await readEvents(profile)).filter(event=>event.kind==='notification');
  const before=(await history()).length,previousToasts=(await notifications()).length;
  await setScenario(profile,'steamPairs');
  await check(target);
  await check(target);
  await waitUntil(async()=>(await notifications()).length>=previousToasts+2,'Two new giveaways from four listings');
  const records=await history();
  assert.equal(records.length,before+2);
  const titles=['Breathedge','Vampire Party'];
  const cards=records.filter(record=>titles.includes(record.title));
  assert.deepEqual(cards.map(card=>card.title).sort(),titles);
  for(const card of cards) {
    assert.deepEqual(card.detectedSources,['freeSteamKeys','gamerPower']);
    assert.equal(card.url,card.title==='Breathedge'
      ? 'https://www.fanatical.com/en/game/breathedge'
      : 'https://store.steampowered.com/app/5711280/');
  }
  await browser.execute(()=>document.querySelector('.history-list').scrollTo(0,0));
  await waitUntil(()=>browser.execute(ids=>ids.every(id=>document.querySelector('[data-notification-id="'+id+'"]')),
    cards.map(card=>card.id)),'Both Steam cards displayed');
  for(const language of ['en','ru']) {
    if(language!==settings.languageCode) {
      await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...settings,languageCode:language});
    }
    await waitUntil(()=>browser.execute(lang=>document.documentElement.lang===lang,language),'Steam pairs language '+language);
    const breathedge=cards.find(card=>card.title==='Breathedge');
    assert.equal(await browser.$('[data-notification-id="'+breathedge.id+'"] small').getText(),
      'Steam · Fanatical · '+(language==='ru'?'Раздача':'Giveaway'));
    for(const [width,height] of [[1100,740],[760,600]]) {
      await setClientSize(browser,width,height);
      const viewport=await settledHistoryViewport(browser);
      await browser.saveScreenshot(path.join(evidence,language+'-'+width+'x'+height+'-pairs.png'));
      for(const card of cards) {
        const row=viewport.visible.find(item=>item.id===card.id);
        assert.ok(row&&row.top>=-1&&row.bottom<=viewport.height+1,'Merged card fits inside history: '+card.title);
        assert.equal(row.title,card.title);
      }
    }
  }
  const toasts=(await notifications()).slice(previousToasts).map(event=>event.title).sort();
  assert.deepEqual(toasts,titles.map(title=>'New giveaway: '+title));
  return {cards,toasts};
}

test('native notification titles keep store and type in the history captions',async()=>{
  const titleRoot=await createProfile(),evidence=path.join(report,'notification-titles');
  await fs.mkdir(evidence);
  const expected=[
    {title:'Melstorm game',store:'Steam',kind:'Розыгрыш',prefix:'Новый розыгрыш'},
    {title:'Drunken Goddess Reflux',store:'Steam',kind:'Розыгрыш',prefix:'Новый розыгрыш'},
    {title:'Skull and Bones Deluxe Edition',store:'Epic Games',kind:'Раздача',prefix:'Новая раздача'},
    {title:'Call of Juarez: Gunslinger',store:'Steam',kind:'Раздача',prefix:'Новая раздача'},
  ];
  const expectedCaptions=Object.fromEntries(expected.map(({title,store,kind})=>[title,`${store} · Givee Club · ${kind}`]));
  const expectedToasts=expected.map(({title,prefix})=>`${prefix}: ${title}`).sort();
  let target;
  try {
    target=await launchApp(titleRoot);
    const {browser}=target;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(target);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'silent Givee Club baseline');
    const settings={...(await snapshot(target)).settings,languageCode:'ru',gamerPowerEnabled:true,freeSteamKeysEnabled:true,steamDbEnabled:false,fanaticalEnabled:false};
    await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),settings);
    // Newly enabled feeds get an empty, silent check before the giveaway arrives.
    await check(target);
    await setScenario(titleRoot,'notificationTitles');
    await check(target);
    const notifications=async()=> (await readEvents(titleRoot)).filter(event=>event.kind==='notification');
    await waitUntil(async()=>(await notifications()).length>=expected.length,'four Givee Club notifications');
    const toasts=(await notifications()).map(event=>event.title).sort();
    assert.deepEqual(toasts,expectedToasts);

    await waitUntil(()=>browser.execute(()=>document.querySelectorAll('.history-list .history-item-main small').length===4),'four Givee Club cards');
    const measurements=[];
    for (const [width,height] of [[960,600],[1100,740]]) {
      await setClientSize(browser,width,height);
      const viewport=await settledHistoryViewport(browser);
      const captions=await browser.execute(()=>Object.fromEntries([...document.querySelectorAll('.history-list .history-item-main')].map(card=>[
        card.querySelector('strong').textContent,card.querySelector('small').textContent.trim(),
      ])));
      assert.deepEqual(captions,expectedCaptions);
      assert.equal(viewport.visible.length,expected.length);
      assert.ok(viewport.visible.every(row=>row.top>=-1&&row.bottom<=viewport.height+1),'Each card and caption fits in the history viewport');
      await browser.saveScreenshot(path.join(evidence,`ru-${width}x${height}-history.png`));
      measurements.push({width,height,captions,visible:viewport.visible});
    }
    // Deliver the cleaned GamerPower title before FreeSteamKeys joins the campaign.
    const game="Letter Quest: Grimm's Journey Remastered";
    await setScenario(titleRoot,'fanaticalGamerPower');
    await check(target);
    await waitUntil(async()=>(await notifications()).length>toasts.length,'Letter Quest notification');
    const history=()=>browser.execute(()=>window.__TAURI_INTERNALS__.invoke('get_notification_history'));
    const first=(await history()).find(record=>record.title===game);
    assert.ok(first,'GamerPower title is cleaned before delivery');
    await setScenario(titleRoot,'fanaticalOverlap');
    await check(target);
    await check(target);
    const records=await history();
    assert.equal(records.length,expected.length+1);
    const merged=records.find(record=>record.id===first.id);
    assert.ok(merged,'The first notification is still the history anchor');
    assert.equal(merged.title,game);
    assert.equal(merged.url,'https://www.fanatical.com/en/game/letter-quest-grimms-journey-remastered');
    assert.equal(merged.originName,'Fanatical');
    assert.deepEqual(merged.detectedSources,['freeSteamKeys','gamerPower']);
    assert.ok(Date.parse(merged.expiresAtUtc)>Date.now());
    const fanaticalToasts=(await notifications()).slice(toasts.length).map(event=>event.title);
    assert.deepEqual(fanaticalToasts,['Новая раздача: '+game]);
    await browser.execute(()=>document.querySelector('.history-list').scrollTo(0,0));
    await waitUntil(()=>browser.execute(id=>document.querySelector('[data-notification-id="'+id+'"] small')
      ?.textContent.trim()==='Steam · Fanatical · Раздача',merged.id),'Fanatical caption without detector names');
    const layouts=[];
    for(const language of ['ru','en']) {
      await browser.execute(settings=>window.__TAURI_INTERNALS__.invoke('update_settings',{settings}),{...settings,languageCode:language});
      await waitUntil(()=>browser.execute(lang=>document.documentElement.lang===lang,language),'Fanatical language '+language);
      for(const [width,height] of [[1100,740],[960,600],[760,600]]) {
        await setClientSize(browser,width,height);
        const prefix=path.join(evidence,language+'-'+width+'x'+height);
        const card=await captureFanaticalHistory(browser,merged,language,prefix);
        const headings=await captureSettingsHeadings(browser,language,prefix);
        layouts.push({language,width,height,card,headings});
      }
    }
    await browser.$('[data-notification-id="'+merged.id+'"] .history-open').click();
    await waitUntil(async()=>(await readEvents(titleRoot)).some(event=>event.kind==='openUrl'&&event.url===merged.url),'Open Fanatical from merged card');
    const steamPairs=await checkSteamPairs(target,titleRoot,evidence);
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify({toasts,measurements,fanaticalToasts,layouts,steamPairs},null,2)+'\n');
  } catch(error) {
    if(target) await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target) await target.stop();}
    finally {await preserveProfile(titleRoot,evidence);}
  }
  await checkDirectFanatical(path.join(evidence,'direct'));
  await checkPendingFanatical(path.join(evidence,'waiting'));
},{timeout:240_000});

test('native history shows focus rings for keyboard navigation and none for mouse scrolling',async()=>{
  const focusRoot=await createProfile(),evidence=path.join(report,'history-focus');
  await fs.mkdir(evidence);
  let target;
  try {
    target=await launchApp(focusRoot);
    const browser=target.browser;
    await waitUntil(async()=>{
      const {monitor}=await snapshot(target);
      return !monitor.isChecking&&monitor.lastSuccessfulCheckUtc!==null;
    },'native history fixture baseline');
    await setScenario(focusRoot,'largeHistory');
    await check(target);
    await waitUntil(async()=>(await snapshot(target)).counts.unreadNotifications===240,'native history fixture is populated');
    await browser.$('.history-item[aria-posinset="1"] .history-open').waitForDisplayed();
    assert.equal(await browser.$('.history-list').getAttribute('tabindex'),'-1');
    const helper=path.join(repository,'tests/GiveawayScout.WindowsUi/bin/Debug/net10.0-windows/GiveawayScout.WindowsUi.dll');
    const input=async action=>{
      const viewport=action==='tab'?null:await browser.execute(action=>{
        const list=document.querySelector('.history-list'),rect=list.getBoundingClientRect();
        return {width:innerWidth,height:innerHeight,dpr:devicePixelRatio,
          x:Math.round(rect.left+list.clientWidth-(action==='click'?4:list.clientWidth/2)),
          y:Math.round(rect.top+list.clientHeight/2)};
      },action);
      await promisify(execFile)(dotnet,[helper,'--history-focus',String(target.child.pid),action,focusRoot,JSON.stringify(viewport)],
        {windowsHide:true,timeout:15_000});
    };
    const focus=(selector,pseudo)=>browser.execute(({selector,pseudo})=>{
      const element=document.querySelector(selector);
      if(!element)return null;
      const style=getComputedStyle(element,pseudo);
      return {focused:element===document.activeElement,visible:element.matches(':focus-visible'),
        outline:style.outlineStyle,width:style.outlineWidth,color:style.outlineColor};
    },{selector,pseudo});
    const ring={focused:true,visible:true,outline:'solid',width:'2px',color:'rgb(120, 137, 219)'};
    const measurements=[];
    for(const [width,height] of [[1100,740],[960,600]]) {
      await setClientSize(browser,width,height);
      const label=width+'x'+height;
      await browser.execute(()=>{
        document.activeElement?.blur();
        document.querySelector('.history-list').scrollTop=0;
      });
      await settledHistoryViewport(browser);
      await input('click');
      await waitUntil(async()=>(await focus('.history-list')).focused,'native gutter click focuses history');
      const pointer=await focus('.history-list');
      assert.equal(pointer.visible,false);
      assert.equal(pointer.outline,'none');
      await browser.saveScreenshot(path.join(evidence,label+'-pointer-click.png'));
      await input('wheel');
      await waitUntil(async()=>(await historyViewport(browser)).top>0,'native wheel scrolls history');
      const wheel=await focus('.history-list');
      assert.equal(wheel.outline,'none');
      await browser.saveScreenshot(path.join(evidence,label+'-pointer-wheel.png'));

      await browser.execute(()=>{
        document.querySelector('.history-list').scrollTop=0;
        document.querySelector('.history-toolbar button').focus({preventScroll:true});
      });
      await input('tab');
      await waitUntil(async()=>(await focus('.history-open:focus','::after'))?.visible,'native Tab enters a history card');
      const card=await focus('.history-open:focus','::after');
      assert.deepEqual(card,ring);
      await browser.saveScreenshot(path.join(evidence,label+'-keyboard-card.png'));
      await input('tab');
      await waitUntil(async()=>(await focus('.mark-read-button:focus'))?.visible,'native Tab reaches Mark read');
      const button=await focus('.mark-read-button:focus');
      assert.deepEqual(button,ring);
      await browser.saveScreenshot(path.join(evidence,label+'-keyboard-read.png'));

      // Programmatic list focus inherits keyboard modality and stays out of the Tab order.
      await browser.execute(()=>document.querySelector('.history-list').focus({preventScroll:true}));
      const list=await focus('.history-list');
      assert.deepEqual(list,ring);
      await browser.saveScreenshot(path.join(evidence,label+'-keyboard-list.png'));
      measurements.push({width,height,pointer,wheel,card,button,list});
    }
    await fs.writeFile(path.join(evidence,'result.json'),JSON.stringify(measurements,null,2)+'\n');
  } catch(error) {
    if(target)await target.browser.saveScreenshot(path.join(evidence,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(target)await target.stop();}
    finally {await preserveProfile(focusRoot,evidence);}
  }
},{timeout:120_000});

test('native paged history virtualizes 240 parsed campaigns and preserves an older viewport on arrival',async()=>{
  const historyRoot=await createProfile(),historyReport=path.join(report,'large-paged-history');
  await fs.mkdir(historyReport);
  let historyApp;
  try {
    historyApp=await launchApp(historyRoot);
    const browser=historyApp.browser;
    const invoke=(command,args)=>browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
    const state=()=>invoke('get_storage_snapshot');
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.monitor.lastSuccessfulCheckUtc!==null;},'isolated history baseline');
    await setScenario(historyRoot,'largeHistory');await invoke('check_now');
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.counts.notificationHistory===240;},'240 source records stored in SQLite',45_000);
    const expected=await invoke('get_notification_history');
    assert.equal(expected.length,240);
    const pages=[],paged=[];
    let cursor=null;
    do {
      const page=await invoke('get_notification_history_page',{cursor});
      pages.push(page.items.length);paged.push(...page.items);cursor=page.nextCursor;
    } while(cursor!==null);
    assert.deepEqual(pages,[50,50,50,50,40]);
    assert.deepEqual(paged.map(item=>item.id),expected.map(item=>item.id),'native IPC pages retain canonical SQL order');
    assert.equal(new Set(paged.map(item=>item.id)).size,240);
    await browser.$(`[data-notification-id="${expected[0].id}"]`).waitForDisplayed();
    assert.equal(await browser.$('.history-toolbar > span').getText(),'Unread: 240');
    await invoke('mark_notification_read',{notificationId:expected[1].id});
    await waitUntil(async()=>(await state()).counts.unreadNotifications===239,'one read card for layout comparison');
    const originalRect=await browser.getWindowRect();
    const originalInner=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
    const chromeWidth=originalRect.width-originalInner.width,chromeHeight=originalRect.height-originalInner.height;
    const measurements=[];
    for(const language of ['en','ru']) {
      await invoke('update_settings',{settings:{...(await state()).settings,languageCode:language}});
      await waitUntil(async()=>await browser.execute(()=>document.documentElement.lang)===language,'large history screenshot language '+language);
      for(const [width,height] of [[1100,740],[760,600]]) {
        await browser.setWindowRect(originalRect.x,originalRect.y,width+chromeWidth,height+chromeHeight);
        await waitUntil(async()=>await browser.execute(size=>innerWidth===size.width&&innerHeight===size.height,{width,height}),'exact large history client size '+width+'x'+height);
        await browser.$(`[data-notification-id="${expected[0].id}"]`).waitForDisplayed();
        await waitUntil(async()=>await browser.execute(id=>{const row=document.querySelector(`[data-notification-id="${id}"]`);return row&&!row.classList.contains('unread');},expected[1].id),'read/unread layout settled');
        await browser.saveScreenshot(path.join(historyReport,language+'-'+width+'x'+height+'.png'));
        measurements.push({...await historyViewport(browser),language,width,height});
      }
    }
    await invoke('update_settings',{settings:{...(await state()).settings,languageCode:'en'}});
    await waitUntil(async()=>await browser.execute(()=>document.documentElement.lang)==='en','restore English for history actions');
    await fs.writeFile(path.join(historyReport,'walk-expected.json'),JSON.stringify(expected.map((item,index)=>({id:item.id,position:index+1,title:item.title})),null,2)+'\n');
    const initialWalk=await settledHistoryViewport(browser);
    await fs.writeFile(path.join(historyReport,'walk-start.json'),JSON.stringify({expected:expected.map((item,index)=>({id:item.id,position:index+1,title:item.title})),viewport:initialWalk},null,2)+'\n');
    const walked=await walkHistory(browser,expected.at(-1).id,{wheel:false,onStep:entry=>fs.appendFile(path.join(historyReport,'walk-trace.jsonl'),JSON.stringify(entry)+'\n')});
    await fs.writeFile(path.join(historyReport,'walk-result.json'),JSON.stringify({seen:walked.seen,expected:expected.map(item=>item.id),heights:walked.heights,largestDom:walked.largestDom,last:walked.last},null,2)+'\n');
    assert.deepEqual(walked.seen,expected.map(item=>item.id),'WebView2 scrolling visits every stored campaign');
    assert.ok(walked.heights.length>=2,'production parsed long titles create different card heights');
    await browser.saveScreenshot(path.join(historyReport,'oldest-page.png'));
    const anchor=historyAnchor(walked.last);
    await setScenario(historyRoot,'largeHistoryNew');await invoke('check_now');
    await waitUntil(async()=>{const current=await state();return !current.monitor.isChecking&&current.counts.notificationHistory===241;},'one new campaign while reading an older page');
    const newFirst=(await invoke('get_notification_history'))[0].id;
    await waitUntil(async()=>await browser.execute(first=>{
      const list=document.querySelector('.history-list');
      return list?.getAttribute('aria-busy')==='false'&&list.dataset.historyFirstId===first;
    },newFirst),'new native history committed after cursor-chain refresh');
    await waitUntil(async()=>{
      const view=await historyViewport(browser),row=view.visible.find(row=>row.id===anchor.id);
      return row&&Math.abs(row.top-anchor.top)<=2;
    },'native arrival preserves the visible campaign and its offset');
    const unread=walked.last.visible.find(row=>row.top>=0&&row.bottom<=walked.last.height)??walked.last.visible[0];
    await browser.$(`[data-notification-id="${unread.id}"] .mark-read-button`).click();
    await waitUntil(async()=>(await state()).counts.unreadNotifications===239,'read one old visible campaign');
    await browser.$('.history-toolbar button').click();
    await waitUntil(async()=>(await state()).counts.unreadNotifications===0,'mark all includes all unloaded native pages');
    await scrollHistory(browser,-(await historyViewport(browser)).scrollHeight,{wheel:false});
    await waitUntil(async()=>await browser.$(`[data-notification-id="${newFirst}"] strong`).getText()==='New arrival while reading older history','return to newly arrived first campaign');
    assert.equal(await browser.$(`[data-notification-id="${newFirst}"] .unread-dot`).isExisting(),false);
    await browser.$('.header-button').click();await selectSettingsSection(browser,'application');await browser.$('button=Русский').click();
    await browser.$('.dialog-actions .primary-button').click();await browser.$('[role="dialog"]').waitForExist({reverse:true});
    await browser.setWindowRect(originalRect.x,originalRect.y,760+chromeWidth,600+chromeHeight);
    await waitUntil(async()=>await browser.execute(()=>innerWidth===760&&innerHeight===600),'exact final compact history size');
    const compact=await browser.execute(()=>({width:innerWidth,overflow:document.documentElement.scrollWidth>innerWidth,mounted:document.querySelectorAll('.history-item').length}));
    assert.equal(compact.overflow,false,JSON.stringify(compact));assert.ok(compact.mounted<=30,JSON.stringify(compact));
    await browser.saveScreenshot(path.join(historyReport,'compact-russian.png'));
    await browser.$('.header-button').click();await selectSettingsSection(browser,'updatesData');
    await browser.execute(()=>{window.confirm=()=>true;});await browser.$('.danger-button').scrollIntoView({block:'center'});await browser.$('.danger-button').click();
    await waitUntil(async()=>(await state()).counts.notificationHistory===0,'clear all paged native history');
    await browser.$('.settings-footer .dialog-actions .secondary-button').click();await browser.$('[role="dialog"]').waitForExist({reverse:true});
    await waitUntil(async()=>await browser.$$('.history-item').length===0,'cleared virtual rows disappear');
    assert.equal(await browser.$('.history-toolbar > span').getText(),'Непрочитанных: 0');
    await fs.writeFile(path.join(historyReport,'result.json'),JSON.stringify({pages,records:expected.map(item=>({id:item.id,title:item.title})),largestDom:walked.largestDom,heights:walked.heights,anchor,compact,measurements},null,2)+'\n');
  } catch(error) {
    if(historyApp)await historyApp.browser.saveScreenshot(path.join(historyReport,'failure.png')).catch(()=>{});
    if(error.historySettling)await fs.writeFile(path.join(historyReport,'walk-settling-failure.json'),JSON.stringify(error.historySettling,null,2)+'\n');
    throw error;
  } finally {
    try {if(historyApp)await historyApp.stop();}
    finally {await preserveProfile(historyRoot,historyReport);}
  }
},{timeout:180_000});

test('hidden Games for Farm giveaways use a neutral history label and open the list',async () => {
  const adultRoot=await createProfile();
  const adultReport=path.join(report,'games-for-farm-hidden-adult');
  await fs.mkdir(adultReport);
  let adultApp;
  const invoke=(command,args={})=>adultApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  const source=async()=>(await state()).monitor.sourceStates.find(item=>item.source==='gamesForFarm');
  const checkAdultSource=async()=>{
    const previous=(await source()).lastCompletedAtUtc;
    await invoke('check_now');
    await waitUntil(async()=>{
      const current=await source();
      return current.phase==='ok' && current.lastCompletedAtUtc!==previous;
    },'Games for Farm check completed');
  };
  try {
    adultApp=await launchApp(adultRoot);
    await waitUntil(async()=>(await source()).phase==='ok','Games for Farm baseline');
    const browser=adultApp.browser;
    const optionSelector='#settings-panel-notifications #notifications-hidden-adult-gff';
    const captionSelector=optionSelector+' + span strong';
    const option=()=>browser.$(optionSelector);
    const optionChecked=()=>browser.execute(selector=>document.querySelector(selector)?.checked,optionSelector);
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'notifications');
    const caption=browser.$(captionSelector);
    await caption.waitForDisplayed();
    assert.equal((await state()).settings.gamesForFarmAdultNotificationsEnabled,true);
    assert.equal(await optionChecked(),true);
    assert.equal(await caption.getText(),'Hidden 18+ giveaways from Games for Farm');
    await option().click();
    assert.equal(await optionChecked(),false);
    assert.equal((await state()).settings.gamesForFarmAdultNotificationsEnabled,true);
    await saveSettings(browser);
    assert.equal((await state()).settings.gamesForFarmAdultNotificationsEnabled,false);
    await browser.$('.header-button').click();
    await selectSettingsSection(browser,'notifications');
    assert.equal(await optionChecked(),false);
    await option().click();
    assert.equal(await optionChecked(),true);
    await saveSettings(browser);
    assert.equal((await state()).settings.gamesForFarmAdultNotificationsEnabled,true);
    await checkAdultSource();
    assert.equal((await state()).counts.notificationHistory,0);
    await setScenario(adultRoot,'gamesForFarmHiddenAdult');
    await checkAdultSource();
    await waitUntil(async()=>(await state()).counts.notificationHistory===1,'one hidden giveaway');
    const {items}=await invoke('get_notification_history_page',{cursor:null});
    assert.deepEqual(items.map(({title,url,source})=>({title,url,source})),[
      {title:'New 18+ giveaway',url:'https://give.gamesforfarm.com/',source:'gamesForFarm'},
    ]);
    await waitUntil(async()=>(await readEvents(adultRoot)).some(event=>event.kind==='notification'&&event.title==='New 18+ giveaway'),'neutral notification');
    const open=browser.$('.history-item .history-open');
    await open.waitForDisplayed();
    assert.equal(await open.getAttribute('title'),'Open giveaway list');
    const {settings}=await state();
    await invoke('update_settings',{settings:{...settings,languageCode:'ru'}});
    await waitUntil(async()=>await browser.execute(()=>document.documentElement.lang)==='ru','Russian history labels');
    assert.equal(await open.$('strong').getText(),'Новая раздача 18+');
    assert.match(await open.$('small').getText(),/Games for Farm · Открыть список раздач/);
    assert.equal(await open.getAttribute('title'),'Открыть список раздач');

    const original=await browser.getWindowRect();
    const inner=await browser.execute(()=>({width:innerWidth,height:innerHeight}));
    for(const [width,height] of [[1100,740],[760,600]]) {
      await browser.setWindowRect(original.x,original.y,width+original.width-inner.width,height+original.height-inner.height);
      await waitUntil(async()=>await browser.execute(({width,height})=>innerWidth===width&&innerHeight===height,{width,height}),'history window size');
      await browser.saveScreenshot(path.join(adultReport,width+'x'+height+'-history.png'));
      await browser.$('.header-button').click();
      await selectSettingsSection(browser,'notifications');
      await browser.$(captionSelector).waitForDisplayed();
      await browser.$(optionSelector).scrollIntoView({block:'center'});
      const label='Скрытые раздачи 18+ от Games for Farm';
      await waitUntil(() => browser.execute(({option,caption,expected}) =>
        document.querySelector(option)?.checked === true &&
        document.querySelector(caption)?.textContent?.trim() === expected,
      {option:optionSelector,caption:captionSelector,expected:label}), 'saved Games for Farm setting and label');
      await browser.saveScreenshot(path.join(adultReport,width+'x'+height+'-settings.png'));
      await browser.$('.settings-footer .dialog-actions .secondary-button').click();
      await browser.$('[role="dialog"]').waitForExist({reverse:true});
    }
    await browser.$('.history-item .history-open').click();
    await waitUntil(async()=>(await readEvents(adultRoot)).some(event=>event.kind==='openUrl'),'intercepted opening of the giveaway list');
    assert.deepEqual((await readEvents(adultRoot)).filter(event=>event.kind==='openUrl').map(event=>event.url),['https://give.gamesforfarm.com/']);
    await checkAdultSource();
    assert.equal((await state()).counts.notificationHistory,1);
  } catch(error) {
    if(adultApp) await adultApp.browser.saveScreenshot(path.join(adultReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(adultApp) await adultApp.stop();}
    finally {await preserveProfile(adultRoot,adultReport);}
  }
},{timeout:120_000});

test('test executable refuses startup without an owned temp profile',async () => {
  const env={...process.env};delete env.GIVEAWAY_SCOUT_UI_ROOT;
  const child=spawn(await verifiedArtifact(),[],{env,stdio:['ignore','ignore','pipe'],windowsHide:true,timeout:5_000});
  let output='';child.stderr.on('data',data=>output+=data);
  const [code]=await once(child,'exit');
  assert.equal(code,2,output);
  assert.match(output,/missing GIVEAWAY_SCOUT_UI_ROOT/);
},{timeout:10_000});

test('restore defaults keeps the native profile until saving and persists Rust defaults after restart',async()=>{
  const resetReport=path.join(report,'restore-default-settings');
  await fs.mkdir(resetReport);
  const resetRoot=await createProfile();
  const customLogs=path.join(resetRoot,'custom-logs');
  let resetApp;
  const invoke=(command,args={})=>resetApp.browser.execute(({command,args})=>window.__TAURI_INTERNALS__.invoke(command,args),{command,args});
  const state=()=>invoke('get_storage_snapshot');
  const history=async()=>{
    const {items}=await invoke('get_notification_history_page',{cursor:null});
    return items.map(({id,title,url,readAtUtc})=>({id,title,url,readAtUtc}));
  };
  try {
    resetApp=await launchApp(resetRoot,{epicGamesRegion:'US'});
    await waitUntil(async()=>{
      const {monitor}=await state();
      return !monitor.isChecking && monitor.lastSuccessfulCheckUtc!==null;
    },'reset defaults baseline');
    const defaults=await invoke('get_default_settings');
    assert.equal(defaults.languageCode,null);
    assert.equal(defaults.initialSyncMode,null);
    assert.equal(defaults.logDirectory,null);
    assert.equal(defaults.gamerPowerEnabled,true);
    assert.equal(defaults.steamDbEnabled,true);
    assert.equal(defaults.fanaticalEnabled,true);
    assert.deepEqual(defaults.logLevels,{error:true,warn:true,info:true,debug:true});
    assert.equal(defaults.logFileCount,3);
    assert.equal(defaults.logMaxFileSizeMb,5);
    assert.equal(defaults.zerosEnabled,true);
    assert.equal(defaults.epicGamesStoreEnabled,true);
    assert.equal(defaults.epicGamesCountry,'US');
    await setScenario(resetRoot,'newGiveaway');
    await invoke('check_now');
    await waitUntil(async()=>(await state()).counts.notificationHistory===1,'history entry before reset');
    const [entry]=await history();
    await invoke('mark_notification_read',{notificationId:entry.id});
    const originalHistory=await history();
    assert.ok(originalHistory[0].readAtUtc);

    await fs.mkdir(customLogs);
    const initial=(await state()).settings;
    assert.equal(initial.initialSyncMode,'silent');
    await invoke('update_settings',{settings:{
      ...initial,
      sourceCheckIntervals:{...initial.sourceCheckIntervals,freeSteamKeys:15,giveeClub:45},
      httpTimeoutSeconds:60,httpRetryCount:4,epicGamesCountry:'DE',epicGamesStoreEnabled:false,
      gamerPowerEnabled:false,steamDbEnabled:false,zerosEnabled:false,fanaticalEnabled:false,
      logLevels:{error:true,warn:false,info:true,debug:false},
      automaticUpdateChecks:false,logMaxFileSizeMb:7,logFileCount:1,logDirectory:customLogs,
    }});
    await resetApp.stop();resetApp=null;
    resetApp=await launchApp(resetRoot,{epicGamesRegion:'US'});
    const browser=resetApp.browser;
    const customLog=path.join(customLogs,'Giveaway Scout.log');
    await fs.access(customLog);
    const capture=[];

    for(const language of ['en','ru']) {
      const settings=(await state()).settings;
      await invoke('update_settings',{settings:{...settings,languageCode:language}});
      await waitUntil(async()=>await browser.execute(()=>document.documentElement.lang)===language,'reset UI language '+language);
      const stored=(await state()).settings;
      await browser.$('.header-button').click();
      const reset=()=>browser.$('[data-testid="restore-default-settings"]');
      const save=()=>browser.$('.settings-footer .dialog-actions .primary-button');
      await reset().waitForEnabled();
      assert.equal(await reset().getText(),language==='ru'?'По умолчанию':'Restore defaults');
      assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(),'15');
      assert.equal(await browser.$('#source-enabled-zeros').isSelected(),false);
      await reset().click();
      await save().waitForEnabled();
      assert.equal(await browser.$('#check-interval-freeSteamKeys').getValue(),String(defaults.sourceCheckIntervals.freeSteamKeys));
      assert.equal(await browser.$('#source-enabled-gamerPower').isSelected(),true);
      assert.equal(await browser.$('#source-enabled-steamDb').isSelected(),true);
      assert.equal(await browser.$('#source-enabled-zeros').isSelected(),true);
      assert.equal(await browser.$('#source-enabled-epicGamesStore').isSelected(),true);
      assert.equal(await browser.$('#epic-games-country').getAttribute('data-value'),'DE');
      assert.equal(await browser.execute(()=>document.documentElement.lang),language);
      assert.deepEqual((await state()).settings,stored);
      assert.deepEqual(await history(),originalHistory);

      for(const [width,height] of [[960,600],[760,600]]) {
        await setClientSize(browser,width,height);
        const geometry=await browser.execute(()=>{
          const footer=document.querySelector('.settings-footer').getBoundingClientRect();
          const buttons=[...document.querySelectorAll('[data-testid="restore-default-settings"], .settings-footer .dialog-actions button')];
          return {
            overflow:document.documentElement.scrollWidth>innerWidth||document.documentElement.scrollHeight>innerHeight,
            inFooter:buttons.map(button=>{
              const bounds=button.getBoundingClientRect();
              return bounds.width>0&&bounds.height>0&&bounds.left>=footer.left&&bounds.right<=footer.right&&bounds.top>=footer.top&&bounds.bottom<=footer.bottom;
            }),
          };
        });
        assert.deepEqual(geometry,{overflow:false,inFooter:[true,true,true]});
        const image=`${language}-${width}x${height}-draft.png`;
        await browser.saveScreenshot(path.join(resetReport,image));
        capture.push({language,width,height,image});
      }

      if(language==='en') {
        await browser.$('.settings-footer .dialog-actions .secondary-button').click();
        await browser.$('button=Discard changes').click();
        await browser.$('.settings-dialog').waitForExist({reverse:true});
        assert.deepEqual((await state()).settings,stored);
      } else {
        await save().click();
        await browser.$('.settings-dialog').waitForExist({reverse:true});
      }
    }

    const expected={...defaults,
      epicGamesCountry:'DE',
      initialSyncMode:initial.initialSyncMode,
      languageCode:await browser.execute(()=>navigator.language.toLowerCase().startsWith('ru')?'ru':'en'),
    };
    assert.deepEqual((await state()).settings,expected);
    assert.equal((await invoke('get_logging_state')).restartRequired,true);
    assert.deepEqual(await history(),originalHistory);
    await resetApp.stop();resetApp=null;
    resetApp=await launchApp(resetRoot,{epicGamesRegion:'US'});
    assert.deepEqual((await state()).settings,expected);
    assert.deepEqual(await history(),originalHistory);
    const logging=await invoke('get_logging_state');
    assert.equal(logging.restartRequired,false);
    samePath(logging.effectiveDirectory,path.join(resetRoot,'logs'));
    assert.ok((await fs.stat(customLog)).size>0);
    await fs.writeFile(path.join(resetReport,'result.json'),JSON.stringify({capture,settings:expected,history:originalHistory,logging},null,2)+'\n');
  } catch(error) {
    if(resetApp) await resetApp.browser.saveScreenshot(path.join(resetReport,'failure.png')).catch(()=>{});
    throw error;
  } finally {
    try {if(resetApp) await resetApp.stop();}
    finally {await preserveProfile(resetRoot,resetReport);}
  }
},{timeout:120_000});
