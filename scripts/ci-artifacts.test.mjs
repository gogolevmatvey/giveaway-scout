import assert from 'node:assert/strict';
import { test } from 'node:test';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  binaryTarget, onlyPackage, pinnedNodeVersion, requireHost, requirePackagingTarget, requireRunner,
  requireVersions, targets, ubuntuCandidateVersion, ubuntuPackages,
} from './ci-artifacts.mjs';

test('Windows and Ubuntu support x64 candidates and compile-only ARM64',()=>{
  assert.deepEqual(Object.keys(targets),['windows-x86_64','windows-aarch64','linux-x86_64','linux-aarch64']);
  for (const [id,target] of Object.entries(targets)) {
    assert.equal(requireHost(id,target.platform,target.arch),target);
    if (target.arch === 'x64') requirePackagingTarget(id);
    else assert.throws(()=>requirePackagingTarget(id));
  }
  assert.throws(()=>requirePackagingTarget('darwin-aarch64'));
});
test('emulation, wrong OS and unknown targets are rejected',()=>{
  assert.throws(()=>requireHost('windows-aarch64','win32','x64'));
  assert.throws(()=>requireHost('darwin-aarch64','linux','arm64'));
  assert.throws(()=>requireHost('../anything','linux','x64'));
});
test('GitHub runner hardware must match even if an emulated process reports ARM64',()=>{
  requireRunner('linux-aarch64','ARM64');
  requireRunner('windows-x86_64','X64');
  assert.throws(()=>requireRunner('linux-aarch64','X64'));
  assert.throws(()=>requireRunner('darwin-aarch64',undefined));
});
test('native ELF architecture is read from bytes',()=>{
  for (const [machine,id] of [[62,'linux-x86_64'],[183,'linux-aarch64']]) {
    const bytes=Buffer.alloc(64); bytes.set([0x7f,69,76,70,2,1]); bytes.writeUInt16LE(machine,18);
    assert.equal(binaryTarget(bytes),id);
  }
});
test('native Windows architecture is read from PE, not the filename',()=>{
  for (const [machine,id] of [[0x8664,'windows-x86_64'],[0xaa64,'windows-aarch64']]) {
    const bytes=Buffer.alloc(128); bytes.write('MZ'); bytes.writeUInt32LE(80,0x3c); bytes.write('PE\0\0',80); bytes.writeUInt16LE(machine,84);
    assert.equal(binaryTarget(bytes),id);
  }
});
test('macOS and malformed binaries do not pass',()=>{
  const bytes=Buffer.alloc(64); bytes.writeUInt32LE(0xfeedfacf,0); bytes.writeUInt32LE(0x100000c,4);
  assert.throws(()=>binaryTarget(bytes));
  assert.throws(()=>binaryTarget(Buffer.from('not an executable')));
  const truncated=Buffer.alloc(64); truncated.write('MZ'); truncated.writeUInt32LE(10000,0x3c);
  assert.throws(()=>binaryTarget(truncated));
});
test('CI and the HTTPS update fixture use the project tool versions',()=>{
  const read=file=>fs.readFileSync(new URL(file,import.meta.url),'utf8');
  const workflow=read('../.github/workflows/desktop-candidate.yml');
  const pkg=JSON.parse(read('../src/GiveawayScout.Desktop/package.json'));
  const toolchain=read('../src/GiveawayScout.Desktop/rust-toolchain.toml');
  const rust=toolchain.match(/^channel\s*=\s*"([^"]+)"$/m)[1];
  assert.equal(workflow.match(/^  RUST_VERSION: (\S+)$/m)?.[1],rust);
  assert.ok(workflow.includes('RUSTUP_TOOLCHAIN: '+rust+'-'));
  assert.equal(workflow.match(/^  NODE_VERSION: (\S+)$/m)?.[1],pinnedNodeVersion);
  assert.equal('pnpm@'+workflow.match(/^  PNPM_VERSION: (\S+)$/m)?.[1],pkg.packageManager);
  const fixture=read('./initialize-update-test-vm.ps1');
  assert.equal(fixture.match(/\$nodeVersion -cne '([^']+)'/)?.[1],pinnedNodeVersion);
});
test('CI builds GPUI for NSIS and Ubuntu DEBs, with no packaging on ARM64',()=>{
  const workflow=fs.readFileSync(new URL('../.github/workflows/desktop-candidate.yml',import.meta.url),'utf8');
  assert.doesNotMatch(workflow,/macos-|apple-darwin|tauri build|AppImage/i);
  assert.match(workflow,/x64: ubuntu-26\.04\b/);
  assert.match(workflow,/cargo check --locked -p giveaway-scout-gpui -p giveaway-scout-cli/);
  assert.match(workflow,/cargo build --locked --release -p giveaway-scout-gpui -p giveaway-scout-cli/);
  assert.match(workflow,/tauri bundle --bundles nsis --no-binary-patching .*components-bundle\.conf\.json/);
  assert.match(workflow,/scripts\/linux\/build\.py --wizard/);
  assert.match(workflow,/version="\$\(node scripts\/ci-artifacts\.mjs deb-version\)"/);
  assert.match(workflow,/--version "\$version" --output "\$CARGO_TARGET_DIR\/release\/bundle\/deb"/);
  for (const step of workflow.split(/^      - /m).slice(1)) {
    if (/inputs\.build_packages|upload-artifact@/.test(step)) {
      assert.match(step,/if: inputs\.build_packages .*matrix\.machine == 'x86_64'/);
    }
  }
});
test('Ubuntu CI checks the standalone Rust installer before Python packaging tests',()=>{
  const workflow=fs.readFileSync(new URL('../.github/workflows/desktop-candidate.yml',import.meta.url),'utf8');
  const step=workflow.split(/^      - /m).find(text=>text.includes('rustc --edition 2024 --test scripts/linux/setup.rs'));
  assert.match(step,/if: runner\.os == 'Linux' && matrix\.machine == 'x86_64'/);
  assert.ok(step.includes('rustfmt --edition 2024 --check scripts/linux/setup.rs'));
  assert.ok(step.includes('rustc --edition 2024 --test scripts/linux/setup.rs -o "$RUNNER_TEMP/scout-setup-tests"'));
  assert.match(step,/^\s*"\$RUNNER_TEMP\/scout-setup-tests"\s*$/m);
  assert.ok(workflow.indexOf(step)<workflow.indexOf('scripts/linux/test_packages.py'));
});
test('Ubuntu x64 tests Fanatical with Chromium Snap and Chrome before packaging',()=>{
  const workflow=fs.readFileSync(new URL('../.github/workflows/desktop-candidate.yml',import.meta.url),'utf8');
  const step=workflow.split(/^      - /m).find(text=>text.includes('pnpm test:fanatical'));
  assert.match(step,/if: runner\.os == 'Linux' && matrix\.machine == 'x86_64'/);
  assert.match(step,/snap install chromium --channel=latest\/stable/);
  assert.doesNotMatch(step,/dbus-run-session/);
  assert.match(step,/pnpm test:fanatical\s*$/);
  assert.ok(workflow.indexOf(step)<workflow.indexOf('scripts/linux/build.py'));
  assert.doesNotMatch(workflow,/build_wpe|SCOUT_INCLUDE_WPE|linux-wpe|--wpe/);
  for (const script of ['test-readers.py', 'epic-reader.test.mjs']) {
    const relative='scripts/linux-chromium/'+script;
    assert.ok(workflow.includes(relative));
    assert.ok(fs.existsSync(new URL('../'+relative,import.meta.url)));
  }
});
test('app/tool versions must be pinned and consistent',()=>{
  const pkg={version:'0.1.0',packageManager:'pnpm@12.31.0'};
  const cargo='version = "0.1.0"\nrust-version = "1.99.1"\n'; const toolchain='channel = "1.101.0"\n';
  const config={version:'0.1.0'}, stale='version = "0.0.5"';
  assert.equal(requireVersions(pkg,config,cargo,toolchain,cargo,cargo).rust,'1.101.0');
  assert.throws(()=>requireVersions(pkg,{version:'0.2.0'},cargo,toolchain,cargo,cargo));
  assert.throws(()=>requireVersions(pkg,config,cargo,toolchain,stale,cargo),/GPUI/);
  assert.throws(()=>requireVersions(pkg,config,cargo,toolchain,cargo,stale),/CLI/);
  assert.throws(()=>requireVersions({...pkg,packageManager:'pnpm@latest'},config,cargo,toolchain,cargo,cargo));
});
test('Ubuntu CI package versions distinguish new runs and retries',()=>{
  const env={GITHUB_RUN_NUMBER:'42',GITHUB_RUN_ATTEMPT:'2'};
  assert.equal(ubuntuCandidateVersion('1.5.0',env),'1.5.0~test.42.2');
  for (const key of Object.keys(env)) {
    for (const value of [undefined,'','0','01','-1','1.2','1/2','1\n']) {
      assert.throws(()=>ubuntuCandidateVersion('1.5.0',{...env,[key]:value}),new RegExp(key));
    }
  }
  assert.throws(()=>ubuntuCandidateVersion('1.5.0~test1',env));
  const script=fileURLToPath(new URL('./ci-artifacts.mjs',import.meta.url));
  const app=JSON.parse(fs.readFileSync(new URL('../src/GiveawayScout.Desktop/package.json',import.meta.url)));
  const result=spawnSync(process.execPath,[script,'deb-version'],{env:{...process.env,...env},encoding:'utf8'});
  assert.equal(result.status,0,result.stderr);
  assert.equal(result.stdout.trim(),app.version+'~test.42.2');
});
test('Ubuntu CI validates both app DEBs but exports only the matching setup DEB',()=>{
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'giveaway-scout-debs-'));
  try {
    const version='1.5.0~test.42.2';
    const gui=path.join(root,`giveaway-scout_${version}_amd64.deb`);
    const cli=path.join(root,`giveaway-scout-cli_${version}_amd64.deb`);
    fs.writeFileSync(gui,'fixture');
    assert.throws(()=>ubuntuPackages(root,version));
    fs.writeFileSync(cli,'fixture');
    assert.deepEqual(ubuntuPackages(root,version),[gui,cli]);
    assert.throws(()=>ubuntuPackages(root,'1.5.0'));
    assert.throws(()=>ubuntuPackages(root,'1.5.0~test.42.1'));
    const wizard=path.join(root,`giveaway-scout-setup_${version}_amd64.deb`);
    assert.throws(()=>ubuntuPackages(root,version,{wizard:true}));
    fs.writeFileSync(wizard,'fixture');
    assert.deepEqual(ubuntuPackages(root,version,{wizard:true}),[wizard]);
    assert.throws(()=>ubuntuPackages(root,version));
    for (const extra of [
      'giveaway-scout-wpe_2.54.6-2_amd64.deb', `giveaway-scout_${version}_amd64.tar.xz`,
      `giveaway-scout-repository_${version}_amd64.deb`, `giveaway-scout-setup_${version}_arm64.deb`,
      'giveaway-scout-setup_1.5.0~test.42.1_amd64.deb', 'install.py',
    ]) {
      const file=path.join(root,extra);
      fs.writeFileSync(file,'fixture');
      assert.throws(()=>ubuntuPackages(root,version,{wizard:true}),/Unexpected Ubuntu release files/);
      fs.unlinkSync(file);
    }
    for (const file of [gui,cli,wizard]) {
      fs.unlinkSync(file);
      assert.throws(()=>ubuntuPackages(root,version,{wizard:true}),/Unexpected Ubuntu release files/);
      fs.mkdirSync(file);
      assert.throws(()=>ubuntuPackages(root,version,{wizard:true}),/regular file/);
      fs.rmdirSync(file);
      fs.writeFileSync(file,'fixture');
    }
  } finally { fs.rmSync(root,{recursive:true,force:true}); }
});
test('Ubuntu setup uses the full Debian revision for a stable candidate',()=>{
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'giveaway-scout-debs-'));
  try {
    const version='1.7.0-2';
    for (const component of ['giveaway-scout','giveaway-scout-cli','giveaway-scout-setup']) {
      fs.writeFileSync(path.join(root,`${component}_${version}_amd64.deb`),'fixture');
    }
    assert.deepEqual(ubuntuPackages(root,version,{wizard:true}),[path.join(root,'giveaway-scout-setup_1.7.0-2_amd64.deb')]);
    assert.throws(()=>ubuntuPackages(root,'1.7.0',{wizard:true}));
  } finally { fs.rmSync(root,{recursive:true,force:true}); }
});
test('artifact allowlist rejects absent and ambiguous package outputs',()=>{
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'giveaway-scout-ci-test-'));
  try {
    assert.throws(()=>onlyPackage(root,'.deb'));
    fs.writeFileSync(path.join(root,'one.deb'),'fixture');
    assert.equal(onlyPackage(root,'.deb'),path.join(root,'one.deb'));
    fs.writeFileSync(path.join(root,'two.deb'),'fixture');
    assert.throws(()=>onlyPackage(root,'.deb'));
  } finally { fs.rmSync(root,{recursive:true,force:true}); }
});

test('source ignore rules exclude local data and signing secrets but keep public sources and keys',()=>{
  const temporary=fs.mkdtempSync(path.join(os.tmpdir(),'giveaway-scout-ignore-test-'));
  const project=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
  try {
    const gitDirectory=path.join(temporary,'test.git');
    const globalConfig=path.join(temporary,'empty-gitconfig');
    fs.writeFileSync(globalConfig,'');
    const env={...process.env,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:globalConfig};
    const initialized=spawnSync('git',['init','--bare','--quiet',gitDirectory],{env,encoding:'utf8'});
    assert.equal(initialized.status,0,initialized.stderr);
    const ignored=[
      'dist/win-x64/GiveawayScout.exe','release-staging/latest.json',
      'Plan.md',
      'artifacts/internal/windows-x86_64/candidate.json',
      'private/profile/settings.json','giveaway-scout.db','giveaway-scout.db-wal',
      'giveaway-scout.db.corrupt-test.backup','profile.sqlite3',
      'Giveaway Scout.log','.env','.env.production','updater.key',
      'updater.key.enc','windows.pfx','apple.p12','signing.pem',
      'src/GiveawayScout.Desktop/node_modules/example/package.json',
      'src/GiveawayScout.Desktop/src-tauri/target-windows-x64-next/release/giveaway-scout.exe',
      'src/GiveawayScout.Desktop/src-tauri/target-windows-x64-next/release/giveaway-scout-cli.exe',
      'src/GiveawayScout.Desktop/src-tauri/target-installer-tests/release/giveaway-scout-cli.exe',
    ];
    const included=[
      'README.md','.env.example','updater.pub',
      'src/GiveawayScout.Desktop/src/App.tsx',
      'src/GiveawayScout.Desktop/src-tauri/Cargo.lock',
      'src/GiveawayScout.Desktop/src-tauri/src/lib.rs',
      'src/GiveawayScout.Desktop/src-tauri/linux/com.giveawayscout.desktop.service',
      'src/GiveawayScout.Desktop/src-tauri/crates/giveaway-scout-notifications/src/lib.rs',
      'src/GiveawayScout.Desktop/src-tauri/installer/components.nsi',
    ];
    for(const file of [...ignored,...included]) {
      const result=spawnSync('git',[
        `--git-dir=${gitDirectory}`,`--work-tree=${project}`,
        'check-ignore','--no-index','--quiet','--',file,
      ],{cwd:project,env,encoding:'utf8'});
      assert.equal(result.status,ignored.includes(file)?0:1,`${file}: ${result.stderr}`);
    }
  } finally { fs.rmSync(temporary,{recursive:true,force:true}); }
});
