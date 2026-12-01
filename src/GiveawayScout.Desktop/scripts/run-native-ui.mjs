import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { desktop, repository, run, windowsToolchain } from './windows-ui-toolchain.mjs';

const args=process.argv.slice(2);
const prebuilt=args.includes('--prebuilt');
const noBuild=args.includes('--no-build');
if (args.some(arg=>arg!=='--no-build' && arg!=='--prebuilt') || (prebuilt && !noBuild)) {
  throw new Error('Usage: pnpm test:ui:native [--no-build [--prebuilt]]');
}
if (process.platform !== 'win32' || process.arch !== 'x64') {
  throw new Error('Run native UI tests with Windows x64 Node.js.');
}
const project = path.join(repository,'tests/GiveawayScout.WindowsUi/GiveawayScout.WindowsUi.csproj');
const environment=prebuilt ? process.env : windowsToolchain().environment;
const dotnet=prebuilt ? environment.GIVEAWAY_SCOUT_DOTNET : path.join(process.env.ProgramFiles,'dotnet/dotnet.exe');
const report=prebuilt ? environment.GIVEAWAY_SCOUT_UI_REPORT
  : path.join(repository,'artifacts/ui-tests',new Date().toISOString().replace(/[:.]/g,'-')+'-'+randomUUID());
if (prebuilt) {
  if (!dotnet || !path.isAbsolute(dotnet) || !fs.statSync(dotnet,{throwIfNoEntry:false})?.isFile()) {
    throw new Error('Set GIVEAWAY_SCOUT_DOTNET to the absolute path of the bundled dotnet.exe.');
  }
  if (!report || !path.isAbsolute(report)) {
    throw new Error('Set GIVEAWAY_SCOUT_UI_REPORT to an absolute report directory.');
  }
  const helper=path.join(path.dirname(project),'bin/Debug/net10.0-windows/GiveawayScout.WindowsUi.dll');
  if (!fs.statSync(helper,{throwIfNoEntry:false})?.isFile()) {
    throw new Error('The prebuilt GiveawayScout.WindowsUi.dll harness is missing.');
  }
} else {
  if (!noBuild) run(process.execPath,['scripts/build-native-ui.mjs'],desktop,environment);
  run(dotnet,['restore',project,'--locked-mode','--nologo'],repository,environment);
  run(dotnet,['build',project,'--no-restore','--nologo','-warnaserror'],repository,environment);
}
fs.mkdirSync(report,{recursive:true});
console.log('Native UI reports:',report);
run(process.execPath,[
  '--test','--test-concurrency=1',
  '--test-reporter=spec','--test-reporter-destination=stdout',
  '--test-reporter=junit',`--test-reporter-destination=${path.join(report,'junit.xml')}`,
  'tests/ui/native.wdio.mjs',
],desktop,{...environment,GIVEAWAY_SCOUT_UI_REPORT:report,GIVEAWAY_SCOUT_DOTNET:dotnet});
