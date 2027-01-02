// Internal CI only: allowlisted artifacts are not a signed/public release.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const pinnedNodeVersion = '26.15.1';
export const targets = Object.freeze({
  'windows-x86_64': { platform:'win32', arch:'x64', rust:'x86_64-pc-windows-msvc' },
  'windows-aarch64': { platform:'win32', arch:'arm64', rust:'aarch64-pc-windows-msvc' },
  'linux-x86_64': { platform:'linux', arch:'x64', rust:'x86_64-unknown-linux-gnu' },
  'linux-aarch64': { platform:'linux', arch:'arm64', rust:'aarch64-unknown-linux-gnu' },
});
const project = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const desktop = path.join(project, 'src/GiveawayScout.Desktop');
const tauri = path.join(desktop, 'src-tauri');

export function requireHost(id, platform, arch) {
  const target = targets[id];
  assert(target, 'Unknown CI target');
  assert.equal(platform, target.platform, 'Wrong operating system');
  assert.equal(arch, target.arch, 'Native architecture required; emulation is not acceptance');
  return target;
}

export function requireRunner(id, runnerArchitecture) {
  const target = targets[id];
  assert(target, 'Unknown CI target');
  assert.equal(runnerArchitecture, target.arch === 'x64' ? 'X64' : 'ARM64',
    'GitHub runner hardware must match the native target; QEMU is not acceptance');
}

export function requirePackagingTarget(id) {
  assert.equal(targets[id]?.arch, 'x64', 'Only Windows and Ubuntu x64 candidates can be packaged');
}

export function binaryTarget(bytes) {
  if (bytes.length >= 64 && bytes.subarray(0,4).equals(Buffer.from([0x7f,69,76,70]))) {
    assert.equal(bytes[4],2,'ELF64 required'); assert.equal(bytes[5],1,'Little endian required');
    return ({62:'linux-x86_64',183:'linux-aarch64'})[bytes.readUInt16LE(18)];
  }
  if (bytes.length >= 64 && bytes.subarray(0,2).toString() === 'MZ') {
    const offset = bytes.readUInt32LE(0x3c);
    assert(offset <= bytes.length - 6, 'Truncated PE header');
    assert.equal(bytes.subarray(offset,offset+4).toString(), 'PE\0\0','Invalid PE header');
    return ({0x8664:'windows-x86_64',0xaa64:'windows-aarch64'})[bytes.readUInt16LE(offset+4)];
  }
  throw new Error('Unsupported native executable format');
}

export function requireVersions(pkg, config, cargoText, toolchainText, gpuiCargo, cliCargo) {
  const rust = toolchainText.match(/^channel\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"$/m)?.[1];
  assert(rust, 'Pinned Rust toolchain required');
  assert.match(pkg.version, /^\d+\.\d+\.\d+$/, 'Stable app version required');
  assert.equal(pkg.version, config.version, 'Frontend and Tauri versions differ');
  for (const [component,text] of [['Cargo',cargoText],['GPUI',gpuiCargo],['CLI',cliCargo]]) {
    const version = text.match(/^version\s*=\s*"([^"]+)"$/m)?.[1];
    assert.equal(pkg.version, version, `Frontend and ${component} versions differ`);
  }
  assert.match(pkg.packageManager, /^pnpm@\d+\.\d+\.\d+$/, 'Pinned pnpm required');
  return { rust, version:pkg.version, pnpm:pkg.packageManager.slice(5) };
}

function command(executable, args, cwd=tauri) {
  const result = spawnSync(executable, args, { cwd, encoding:'utf8', env:process.env, windowsHide:true });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `${executable} failed: ${result.stderr}`);
  return result.stdout.trim();
}

export function verify(id) {
  const target = requireHost(id, process.platform, process.arch);
  if (process.env.GITHUB_ACTIONS === 'true') requireRunner(id, process.env.RUNNER_ARCH);
  const pins = requireVersions(JSON.parse(fs.readFileSync(path.join(desktop,'package.json'))),
    JSON.parse(fs.readFileSync(path.join(tauri,'tauri.conf.json'))),
    fs.readFileSync(path.join(tauri,'Cargo.toml'),'utf8'),
    fs.readFileSync(path.join(desktop,'rust-toolchain.toml'),'utf8'),
    fs.readFileSync(path.join(tauri,'crates/giveaway-scout-gpui/Cargo.toml'),'utf8'),
    fs.readFileSync(path.join(tauri,'crates/giveaway-scout-cli/Cargo.toml'),'utf8'));
  assert.equal(process.versions.node, pinnedNodeVersion, 'Use the pinned Node.js LTS');
  const compiler = command('rustc',['-vV']);
  assert(compiler.split(/\r?\n/).includes(`host: ${target.rust}`), 'Rust host is not the native target');
  assert(compiler.split(/\r?\n/).includes(`release: ${pins.rust}`), 'Unexpected Rust version');
  return {...pins, target};
}

export function onlyPackage(directory, extension) {
  const found = fs.readdirSync(directory).filter(name=>name.endsWith(extension));
  assert.equal(found.length,1,`Exactly one ${extension} package required in ${directory}`);
  const file = path.join(directory,found[0]);
  assert(fs.lstatSync(file).isFile(), 'Artifact must be a regular file, not a symlink');
  return file;
}

// A retry supersedes the earlier attempt, but never a newer workflow run.
// Debian sorts "~" before the stable app version, including its first revision.
export function ubuntuCandidateVersion(version, env=process.env) {
  assert.match(version, /^\d+\.\d+\.\d+$/, 'Stable app version required');
  for (const key of ['GITHUB_RUN_NUMBER','GITHUB_RUN_ATTEMPT']) {
    assert.match(env[key] ?? '', /^[1-9]\d*$/, `Invalid ${key}`);
  }
  return `${version}~test.${env.GITHUB_RUN_NUMBER}.${env.GITHUB_RUN_ATTEMPT}`;
}

function ubuntuComponents(version) {
  return ['giveaway-scout', 'giveaway-scout-cli'].map(name=>`${name}_${version}_amd64.deb`);
}

export function ubuntuPackages(directory, version, {wizard=false}={}) {
  assert(fs.lstatSync(directory).isDirectory(), 'Expected a real Ubuntu package directory');
  const expected = ubuntuComponents(version);
  const setup = `giveaway-scout-setup_${version}_amd64.deb`;
  if (wizard) expected.push(setup);
  const contents = fs.readdirSync(directory);
  assert.deepEqual(contents.sort(), [...expected].sort(), 'Unexpected Ubuntu release files');
  for (const name of expected) {
    assert(fs.lstatSync(path.join(directory,name)).isFile(), 'Ubuntu artifact must be a regular file');
  }
  // CI builds both component packages but distributes only the installer that contains them.
  return (wizard ? [setup] : expected).map(name=>path.join(directory,name));
}

function ubuntuMetadata(deb, version) {
  const inspect = `
import json, runpy, sys
from pathlib import Path
repo = runpy.run_path(sys.argv[1])
path = Path(sys.argv[2])
name, version, arch = repo["inspect_package"](path)
glibc = repo["inspect_abi"](path, arch, repo["SUITES"]["resolute"], name)
print(json.dumps(dict(name=name, version=version, arch=arch, glibc=glibc)))
`;
  const metadata = JSON.parse(command('/usr/bin/python3',
    ['-B','-c',inspect,path.join(project,'scripts/prepare-apt-repository.py'),deb]));
  assert.equal(metadata.version, version, 'DEB version mismatch');
  assert.equal(metadata.arch, 'amd64', 'DEB architecture mismatch');
  assert.equal(path.basename(deb), `${metadata.name}_${version}_amd64.deb`, 'DEB component mismatch');
  return metadata;
}

export function collect(id) {
  requirePackagingTarget(id);
  const verified = verify(id);
  assert.equal(process.env.GITHUB_ACTIONS,'true','Artifact collection is CI-only');
  assert.match(process.env.GITHUB_SHA ?? '',/^[a-f0-9]{40}$/,'Exact source commit required');
  const targetDirectory = path.join(tauri,'target-ci',id);
  assert.equal(path.resolve(process.env.CARGO_TARGET_DIR ?? ''), targetDirectory, 'Unexpected Cargo artifact directory');
  const release = path.join(targetDirectory,'release');
  const extension = process.platform === 'win32' ? '.exe' : '';
  const executable = path.join(release, 'giveaway-scout' + extension);
  const cli = path.join(release, 'giveaway-scout-cli' + extension);
  for (const file of [executable, cli]) {
    assert(fs.lstatSync(file).isFile(),'Native executable must be a regular file');
    assert.equal(binaryTarget(fs.readFileSync(file)),id,'Built binary has the wrong architecture');
  }
  assert.equal(command(cli, ['--version']), `giveaway-scout-cli ${verified.version}`, 'CLI version mismatch');
  let abi = null;
  let debVersion;
  let files;
  if (process.platform === 'win32') {
    files = [executable, onlyPackage(path.join(release,'bundle/nsis'),'.exe'), cli];
  } else {
    debVersion = ubuntuCandidateVersion(verified.version);
    const directory = path.join(release,'bundle/deb');
    files = ubuntuPackages(directory,debVersion,{wizard:true});
    for (const [field,expected] of [['Package','giveaway-scout-setup'],['Version',debVersion],['Architecture','amd64']]) {
      assert.equal(command('dpkg-deb',['--field',files[0],field]), expected, `Setup DEB ${field} mismatch`);
    }
    abi = ubuntuComponents(debVersion).map(name=>ubuntuMetadata(path.join(directory,name),debVersion));
  }
  const output = path.join(project,'artifacts/internal',id);
  assert(!fs.existsSync(output),'Refusing to replace an existing artifact directory');
  fs.mkdirSync(output,{recursive:true});
  const manifest = {schemaVersion:1, target:id, version:verified.version, debVersion, sourceCommit:process.env.GITHUB_SHA,
    rust:verified.rust, node:process.versions.node, runnerArch:process.env.RUNNER_ARCH, osRelease:os.release(), abi,
    publicRelease:false, nativeAcceptance:false, platformSigningVerified:false, updaterSigningVerified:false, files:[]};
  for (const file of files) {
    const bytes = fs.readFileSync(file);
    const name = path.basename(file);
    // Hash and publish the same snapshot of bytes, not a second racy read.
    fs.writeFileSync(path.join(output,name),bytes,{flag:'wx'});
    manifest.files.push({name,size:bytes.length,sha256:createHash('sha256').update(bytes).digest('hex')});
  }
  fs.writeFileSync(path.join(output,'candidate.json'),JSON.stringify(manifest,null,2)+'\n',{flag:'wx'});
  return output;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [mode,id,...extra] = process.argv.slice(2);
  assert.equal(extra.length,0,'Unexpected arguments');
  if (mode === 'deb-version') {
    assert.equal(id,undefined,'Unexpected target for deb-version');
    console.log(ubuntuCandidateVersion(JSON.parse(fs.readFileSync(path.join(desktop,'package.json'))).version));
  } else {
    assert(['verify','collect'].includes(mode),'Use verify|collect and a known target');
    console.log(mode === 'verify' ? verify(id) : collect(id));
  }
}
