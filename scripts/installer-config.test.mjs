import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { verifyComponentInstallerScript, verifyComponentInstallerTranslations, verifyInstallerScript } from './check-installer-bundle.mjs';
import { verifyWindowsCliImports, windowsComponentsOverlay } from './prepare-windows-components.mjs';

const repository=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
const tauri=path.join(repository,'src/GiveawayScout.Desktop/src-tauri');
const config=JSON.parse(fs.readFileSync(path.join(tauri,'tauri.conf.json'),'utf8'));
const nsis=config.bundle.windows.nsis;

test('one NSIS setup uses Windows language, RU/EN and English fallback without changing identity',()=>{
  assert.deepEqual(nsis.languages,['English','Russian']);
  assert.equal(nsis.displayLanguageSelector,false);
  assert.equal(config.identifier,'com.giveawayscout.desktop');
  assert.equal(nsis.installMode ?? 'currentUser','currentUser');
  assert.equal(nsis.template,undefined,'Experimental targets retain the upstream NSIS workflow');
});

test('the finish page keeps the NSIS English text and uses Russian guillemets',()=>{
  const hooks=fs.readFileSync(path.join(tauri,nsis.installerHooks),'utf8');
  assert.ok(hooks.includes('!define MUI_FINISHPAGE_TEXT "$(ScoutFinishText)"'));
  assert.ok(hooks.includes('LangString ScoutFinishText 1033 "$(MUI_TEXT_FINISH_INFO_TEXT)"'));
  assert.match(hooks,/^LangString ScoutFinishText 1049 "[^"\r\n]*Нажмите кнопку «Готово» для выхода из программы установки\."\r?$/m);
});

test('the uninstall confirmation preserves English and uses Russian guillemets',()=>{
  const source=fs.readFileSync(path.join(tauri,'installer/components.nsi'),'utf8');
  const hooks=fs.readFileSync(path.join(tauri,'installer/hooks.nsh'),'utf8');
  assert.match(source,/^!define MUI_UNCONFIRMPAGE_TEXT_TOP "\$\(ScoutUninstallConfirmText\)"\r?\n!insertmacro MUI_UNPAGE_CONFIRM\r?$/m);
  assert.match(hooks,/^LangString ScoutUninstallConfirmText 1033 "\$\(\^NameDA\) will be uninstalled from the following folder\. Click Uninstall to start the uninstallation\."\r?$/m);
  assert.match(hooks,/^LangString ScoutUninstallConfirmText 1049 "Программа \$\(\^NameDA\) будет удалена из вашего ПК\. Нажмите кнопку «Удалить», чтобы удалить программу\."\r?$/m);
});

test('Windows x64 uses a project-owned component template only at packaging time',()=>{
  const windows=JSON.parse(fs.readFileSync(path.join(tauri,'build-windows.conf.json'),'utf8'));
  assert.equal(windows.bundle.windows.nsis.template,'installer/components.nsi');
  const executable=path.resolve(tauri,'target-test/release/giveaway-scout-cli.exe');
  const overlay=windowsComponentsOverlay(executable);
  assert.deepEqual(overlay.bundle.resources,{[executable]:'giveaway-scout-cli.exe'});
  assert.equal(overlay.bundle.windows.nsis.template,windows.bundle.windows.nsis.template);
  assert.equal(config.bundle.resources,undefined,'Plain cargo tests must not require a CLI payload');
});

test('Windows CLI packaging rejects imports that need the Visual C++ Redistributable',()=>{
  const cliWithImports = (dlls) => {
    const bytes = Buffer.alloc(0x400);
    const pe = 0x80, optional = pe + 24, section = optional + 0xf0;
    const rva = 0x1000, start = 0x200;
    bytes.write('MZ');
    bytes.writeUInt32LE(pe, 0x3c);
    bytes.write('PE\0\0', pe);
    bytes.writeUInt16LE(0x8664, pe + 4);
    bytes.writeUInt16LE(1, pe + 6);
    bytes.writeUInt16LE(0xf0, pe + 20);
    bytes.writeUInt16LE(0x20b, optional);
    bytes.writeUInt32LE(16, optional + 108);
    bytes.writeUInt32LE(rva, optional + 120);
    bytes.writeUInt32LE((dlls.length + 1) * 20, optional + 124);
    bytes.writeUInt32LE(rva, section + 12);
    bytes.writeUInt32LE(0x200, section + 16);
    bytes.writeUInt32LE(start, section + 20);
    let name = 0x300;
    for (const [index, dll] of dlls.entries()) {
      bytes.writeUInt32LE(rva + name - start, start + index * 20 + 12);
      name += bytes.write(`${dll}\0`, name);
    }
    return bytes;
  };
  const system = ['KERNEL32.dll', 'ucrtbase.dll', 'api-ms-win-crt-runtime-l1-1-0.dll'];
  verifyWindowsCliImports(cliWithImports(system));
  for (const dll of ['VCRUNTIME140.dll', 'vcruntime140_1.DLL', 'MSVCP140.dll']) {
    assert.throws(() => verifyWindowsCliImports(cliWithImports([...system, dll])),
      { message: `The packaged executable requires ${dll}. Build with a static Visual C++ runtime.` });
  }
  assert.throws(() => verifyWindowsCliImports(cliWithImports(system).subarray(0, 0x220)),
    /Truncated CLI PE section contents/);
});

test('component setup keeps GUI optional, CLI opt-in, safe process checks and preserved update selection',()=>{
  const source=fs.readFileSync(path.join(tauri,'installer/components.nsi'),'utf8');
  assert.equal(verifyComponentInstallerScript(source).cliDefault,false);
  for(const mutated of [
    source.replace('Section /o "$(ScoutCliComponent)" SEC_CLI','Section "$(ScoutCliComponent)" SEC_CLI'),
    source.replace('Call ScoutValidateComponents','; removed validation'),
    source.replace('Call ScoutCheckProfile','; removed profile preflight'),
    source.replace('Call ScoutCheckProcesses','!insertmacro CheckIfAppIsRunning "$INSTDIR\\giveaway-scout.exe" "Scout"'),
    source.replace('QueryFullProcessImageNameW','UncheckedParent'),
    source.replace('Call un.ScoutMaintainInstallation','; removed PATH/autostart cleanup'),
  ]) assert.throws(()=>verifyComponentInstallerScript(mutated));
});

test('setup reuses the preflight maintenance helper and registers the version after maintenance',()=>{
  const source=fs.readFileSync(path.join(tauri,'installer/components.nsi'),'utf8');
  const extraction=source.match(/^[ \t]*File \/oname=giveaway-scout-maintenance\.exe[^\r\n]*/m)?.[0];
  const versionWrite=source.match(/^[ \t]*WriteRegStr SHCTX "\$\{UNINSTKEY\}" "DisplayVersion"[^\r\n]*/m)?.[0];
  assert(extraction && versionWrite);
  verifyComponentInstallerScript(source);

  for(const [mutated,error] of [
    [source.replace(/^(Function ScoutMaintainInstallation)\r?$/m, '$1\n'+extraction), /Reuse the extracted helper/],
    [source.replace('SetOverwrite try','SetOverwrite on'), /Report helper extraction failure/],
    [source.replace('SetOverwrite lastused',''), /Report helper extraction failure/],
    [source.replace('Push "$(ScoutMaintenanceExtractFailed)"','Push "Ignored extraction error"'), /Report helper extraction failure/],
    [source.replace(versionWrite,'').replace(/^([ \t]*Call ScoutMaintainInstallation)\r?$/m,versionWrite+'\n$1'),
      /Register the version after maintenance, components and post-install hooks/],
  ]) {
    assert.notEqual(mutated,source);
    assert.throws(()=>verifyComponentInstallerScript(mutated),error);
  }
});

test('component page keeps names wide and binds both hover descriptions after section declarations',()=>{
  const source=fs.readFileSync(path.join(tauri,'installer/components.nsi'),'utf8');
  const result=verifyComponentInstallerScript(source);
  assert.equal(result.wideComponentList,true);
  assert.equal(result.componentHoverDescriptions,true);
  assert.equal(result.readableDescriptionStates,true);
  const layout='!define MUI_COMPONENTSPAGE_SMALLDESC';
  const block=source.match(/^!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN\r?\n[\s\S]*?^!insertmacro MUI_FUNCTION_DESCRIPTION_END\r?\n/m)?.[0];
  assert(block);
  for(const mutated of [
    source.replace(layout,''),
    source.replace(layout,'')+'\n'+layout,
    source.replace('!define MUI_COMPONENTSPAGE_TEXT_TOP "$(ScoutComponentsText)"',''),
    source.replace('!define MUI_COMPONENTSPAGE_TEXT_COMPLIST "$(ScoutComponentsList)"',''),
    source.replace('!define MUI_COMPONENTSPAGE_TEXT_DESCRIPTION_INFO "$(ScoutComponentsDescriptionInfo)"',''),
    source.replace('!define MUI_PAGE_CUSTOMFUNCTION_SHOW ScoutComponentsShow',''),
    source.replace('!define MUI_CUSTOMFUNCTION_ONMOUSEOVERSECTION ScoutDescriptionColors',''),
    source.replace('!define MUI_CUSTOMFUNCTION_ONMOUSEOVERSECTION ScoutDescriptionColors','')+'\n!define MUI_CUSTOMFUNCTION_ONMOUSEOVERSECTION ScoutDescriptionColors\n',
    source.replace('EnableWindow $mui.ComponentsPage.DescriptionText 1','EnableWindow $mui.ComponentsPage.DescriptionText 0'),
    source.replace('"666666" "F0F0F0"','"FFFFFF" "F0F0F0"'),
    source.replace("System::Call 'user32::InvalidateRect(p $mui.ComponentsPage.DescriptionText, p0, i1)'",''),
    source.replace(block,''),
    source.replace('MUI_DESCRIPTION_TEXT ${SEC_GUI} "$(ScoutGuiDescription)"','MUI_DESCRIPTION_TEXT ${SEC_CLI} "$(ScoutGuiDescription)"'),
    source.replace('MUI_DESCRIPTION_TEXT ${SEC_CLI} "$(ScoutCliDescription)"','MUI_DESCRIPTION_TEXT ${SEC_CLI} "$(UnknownDescription)"'),
    block+source.replace(block,''),
  ]) assert.throws(()=>verifyComponentInstallerScript(mutated));
});

test('updater handoff captures the native open error and accepts only exited or verified parents',()=>{
  const source=fs.readFileSync(path.join(tauri,'installer/components.nsi'),'utf8');
  const wait=source.match(/^Function ScoutWaitForParent\r?\n([\s\S]*?)^FunctionEnd/m)?.[1];
  assert(wait);
  // A native regression probe demonstrated that a second System::Call returned
  // ERROR_FILE_EXISTS (80), losing OpenProcess's ERROR_INVALID_PARAMETER (87).
  assert.match(wait,/OpenProcess\(i0x101000, i0, i r0\)p\.r1\?e'\r?\n\s*Pop \$ScoutWaitResult\r?\n\s*StrCpy \$ScoutWaitHandle \$1/);
  assert.doesNotMatch(wait,/GetLastError/,'Only the captured native error may decide that the PID no longer exists');
  assert.match(wait,/\$ScoutWaitHandle = 0[\s\S]*?\$ScoutWaitResult = 87 \$\{\|\} Return/);
  const firstWait=wait.indexOf('WaitForSingleObject(p $ScoutWaitHandle, i0)');
  const query=wait.indexOf('QueryFullProcessImageNameW');
  assert(firstWait>=0 && firstWait<query,'Check the retained process handle before querying a possibly exited image');
  const beforeQuery=wait.slice(firstWait,query);
  assert.match(beforeQuery,/\$0 = 0[\s\S]*?CloseHandle\(p \$ScoutWaitHandle\)'\r?\n\s*Return/);
  assert.match(beforeQuery,/\$0 != 258[\s\S]*?CloseHandle\(p \$ScoutWaitHandle\)'[\s\S]*?Call ScoutFail/,
    'A failed zero-time wait must not be treated as an exited parent');
  const queryFailure=wait.match(/\$\{If\} \$2 = 0\r?\n([\s\S]*?)\$\{EndIf\}/)?.[1];
  assert(queryFailure);
  assert.match(queryFailure,/WaitForSingleObject\(p \$ScoutWaitHandle, i0\)i\.r0/);
  assert.match(queryFailure,/StrCpy \$ScoutWaitResult \$0\r?\n\s*System::Call 'kernel32::CloseHandle\(p \$ScoutWaitHandle\)'/);
  assert.match(queryFailure,/\$ScoutWaitResult = 0 \$\{\|\} Return/);
  assert.match(queryFailure,/Call ScoutFail/,'A live process with an unreadable image must still be rejected');
  assert.equal((wait.match(/OpenProcess\(/g)??[]).length,1,'Rechecking the same handle must not follow a reused PID');
  assert.match(wait,/\$ScoutWaitPath != "\$INSTDIR\\\$\{MAINBINARYNAME\}\.exe"\r?\n\s*\$\{AndIf\} \$ScoutWaitPath != "\$INSTDIR\\giveaway-scout-cli\.exe"/);
  assert.match(wait,/WaitForSingleObject\(p \$ScoutWaitHandle, i30000\)i\.r0'\r?\n\s*StrCpy \$ScoutWaitResult \$0\r?\n\s*System::Call 'kernel32::CloseHandle\(p \$ScoutWaitHandle\)'/);
  assert.doesNotMatch(wait,/TerminateProcess|RmShutdown/);
});

test('legacy updater without a parent PID retries only busy installed executables',()=>{
  const source=fs.readFileSync(path.join(tauri,'installer/components.nsi'),'utf8');
  const init=source.match(/^Function \.onInit\r?\n([\s\S]*?)^FunctionEnd/m)?.[1];
  const wait=source.match(/^Function ScoutWaitForParent\r?\n([\s\S]*?)^FunctionEnd/m)?.[1];
  const check=source.match(/^Function \$\{Prefix\}ScoutCheckProcesses\r?\n([\s\S]*?)^FunctionEnd/m)?.[1];
  assert(init && wait && check);
  const legacy=wait.slice(wait.indexOf('"/WAITPID="'),wait.indexOf('  ; Never wait on'));
  assert.match(legacy,/\$\{If\} \$\{Errors\}[\s\S]*\$\{If\} \$UpdateMode = 1[\s\S]*GetTickCount\(\)i\.s'\r?\n\s*Pop \$ScoutLegacyWaitStarted/);
  assert.match(init,/Call ScoutWaitForParent\r?\n\s*Call ScoutCheckProcesses\r?\n\s*StrCpy \$ScoutLegacyWaitStarted ""/);
  assert.match(check,/scout_process_retry:\r?\n\s*!insertmacro RestartManager_StartSession/);
  assert.match(check,/RestartManager_EndSession[^\r\n]*\r?\n\s*\$\{IfThen\} \$0 = 0[^\r\n]*\r?\n\s*\$\{If\} \$0 != 234[\s\S]*?Call \$\{Prefix\}ScoutFail[\s\S]*?\$\{EndIf\}\r?\n\s*!if "\$\{Prefix\}" == ""\r?\n\s*\$\{If\} \$ScoutLegacyWaitStarted != ""/);
  assert.match(check,/IntOp \$1 \$1 - \$ScoutLegacyWaitStarted\r?\n\s*\$\{If\} \$1 >= 0\r?\n\s*\$\{AndIf\} \$1 < 10000\r?\n\s*Sleep 200\r?\n\s*Goto scout_process_retry/);
});

test('component instructions and descriptions are localized and Russian uses guillemets',()=>{
  const hooks=fs.readFileSync(path.join(tauri,nsis.installerHooks),'utf8');
  assert.equal(verifyComponentInstallerTranslations(hooks).localizedComponentInstructions,true);
  assert.match(hooks,/^LangString ScoutGuiComponent 1049 "Графическое приложение"\r?$/m);
  assert.match(hooks,/^LangString ScoutCliComponent 1049 "Консольное приложение"\r?$/m);
  for(const mutated of [
    hooks.replace(/^LangString ScoutGuiDescription 1033 .*\r?$/m,''),
    hooks.replace(/^LangString ScoutCliDescription 1049 .*\r?$/m,''),
    hooks.replace(/^LangString ScoutComponentsDescriptionInfo 1049 .*\r?$/m,''),
    hooks.replace(/^LangString ScoutMaintenanceExtractFailed 1049 .*\r?$/m,''),
    hooks.replace(/^LangString ScoutComponentsText 1049 .*$/m,line=>line.replace('«Далее»',String.raw`$\"Далее$\"`)),
    hooks.replace(/^(LangString ScoutComponentsText 1049 .*)«Далее»/m,'$1Далее'),
  ]) assert.throws(()=>verifyComponentInstallerTranslations(mutated));
});

test('setup and uninstaller use the existing multi-resolution app ICO',()=>{
  assert.equal(nsis.installerIcon,'icons/icon.ico');
  assert.equal(nsis.uninstallerIcon,nsis.installerIcon);
  const bytes=fs.readFileSync(path.join(tauri,nsis.installerIcon));
  assert.equal(bytes.readUInt16LE(0),0);
  assert.equal(bytes.readUInt16LE(2),1);
  const sizes=Array.from({length:bytes.readUInt16LE(4)},(_,i)=>bytes[6+16*i] || 256);
  for(const size of [16,32,256]) assert(sizes.includes(size),`Missing ${size}px icon`);
});

test('sidebar is an opaque uncompressed 24-bit 164 x 314 BMP3 asset',()=>{
  assert.equal(nsis.sidebarImage,'installer/sidebar.bmp');
  const bytes=fs.readFileSync(path.join(tauri,nsis.sidebarImage));
  assert.equal(bytes.subarray(0,2).toString(),'BM');
  assert.equal(bytes.readUInt32LE(2),bytes.length);
  assert.equal(bytes.readUInt32LE(14),40);
  assert.equal(bytes.readInt32LE(18),164);
  assert.equal(bytes.readInt32LE(22),314);
  assert.equal(bytes.readUInt16LE(28),24);
  assert.equal(bytes.readUInt32LE(30),0);
});

test('sidebar reuses the original SVG logo rather than introducing another app icon',()=>{
  const source=fs.readFileSync(path.join(tauri,'icon-source.svg'),'utf8');
  const sidebar=fs.readFileSync(path.join(tauri,'installer/sidebar.svg'),'utf8');
  const original=source.match(/<svg[^>]*>([\s\S]*)<\/svg>/)?.[1];
  const reused=sidebar.match(/<svg id="app-logo"[^>]*>([\s\S]*?)<\/svg>/)?.[1];
  assert(original && reused);
  const normalize=value=>value.replace(/\s+/g,' ').trim();
  assert.equal(normalize(reused),normalize(original));
});

test('generated-script guard rejects old English-only setup, empty icons and unwanted language selection',()=>{
  const source=`!define VERSION "${config.version}"\n!define BUNDLEID "${config.identifier}"\n!define DISPLAYLANGUAGESELECTOR "false"\n!define INSTALLERICON "C:/repo/icons/icon.ico"\n!define UNINSTALLERICON "C:/repo/icons/icon.ico"\n!define SIDEBARIMAGE "C:/repo/installer/sidebar.bmp"\n!insertmacro MUI_LANGUAGE "English"\n!insertmacro MUI_LANGUAGE "Russian"\n`;
  assert.equal(verifyInstallerScript(source,config).automaticLanguage,true);
  for(const mutated of [
    source.replace('!insertmacro MUI_LANGUAGE "Russian"',''),
    source.replace('DISPLAYLANGUAGESELECTOR "false"','DISPLAYLANGUAGESELECTOR "true"'),
    source.replace('INSTALLERICON "C:/repo/icons/icon.ico"','INSTALLERICON ""'),
    source.replace('SIDEBARIMAGE "C:/repo/installer/sidebar.bmp"','SIDEBARIMAGE ""'),
    source.replace(config.identifier,'com.giveawayscout.desktop.e2e'),
  ]) assert.throws(()=>verifyInstallerScript(mutated,config));
});
