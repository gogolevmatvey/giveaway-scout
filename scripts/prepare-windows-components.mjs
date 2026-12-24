// Builds a bundle-only overlay. Plain cargo test/build never needs the CLI payload.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { binaryTarget } from './ci-artifacts.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const tauri = path.join(repository, 'src/GiveawayScout.Desktop/src-tauri');

export function windowsComponentsOverlay(cliExecutable) {
  assert(path.isAbsolute(cliExecutable), 'CLI payload must use an absolute path');
  return {
    bundle: {
      resources: { [cliExecutable]: 'giveaway-scout-cli.exe' },
      windows: { nsis: { template: 'installer/components.nsi' } },
    },
  };
}

export function verifyWindowsCliImports(bytes) {
  assert.equal(binaryTarget(bytes), 'windows-x86_64', 'Expected a Windows x64 CLI');
  const pe = bytes.readUInt32LE(0x3c);
  const optional = pe + 24;
  assert(optional <= bytes.length, 'Truncated CLI PE header');
  const sectionCount = bytes.readUInt16LE(pe + 6);
  const optionalSize = bytes.readUInt16LE(pe + 20);
  const sections = optional + optionalSize;
  assert(optionalSize >= 128 && sections + sectionCount * 40 <= bytes.length,
    'Truncated CLI PE sections or import directory');
  assert.equal(bytes.readUInt16LE(optional), 0x20b, 'Expected a PE32+ CLI');
  assert(bytes.readUInt32LE(optional + 108) >= 2, 'Missing CLI PE import directory');

  // Resolve PE virtual addresses to bytes backed by the file.
  const fileRange = (rva) => {
    for (let section = sections; section < sections + sectionCount * 40; section += 40) {
      const delta = rva - bytes.readUInt32LE(section + 12);
      const size = bytes.readUInt32LE(section + 16);
      if (delta >= 0 && delta < size) {
        const start = bytes.readUInt32LE(section + 20);
        assert(start + size <= bytes.length, 'Truncated CLI PE section contents');
        return { start: start + delta, end: start + size };
      }
    }
    throw new Error('CLI PE import address is outside the file');
  };

  const imports = fileRange(bytes.readUInt32LE(optional + 120));
  const end = imports.start + bytes.readUInt32LE(optional + 124);
  assert(end <= imports.end, 'Truncated CLI PE import descriptors');
  const redistributableDll = /^(?:(?:vcruntime|msvcp|msvcr|concrt|vcomp|vccorlib)\d[\da-z_]*|ucrtbased)\.dll$/i;
  for (let descriptor = imports.start; descriptor + 20 <= end; descriptor += 20) {
    if (bytes.subarray(descriptor, descriptor + 20).every(byte => byte === 0)) return;
    const name = fileRange(bytes.readUInt32LE(descriptor + 12));
    const terminator = bytes.indexOf(0, name.start);
    assert(terminator > name.start && terminator < name.end, 'Invalid CLI PE import name');
    const dll = bytes.toString('ascii', name.start, terminator);
    // Setup uses this same EXE before any prerequisites have been installed.
    assert(!redistributableDll.test(dll), `The packaged executable requires ${dll}. Build with a static Visual C++ runtime.`);
  }
  throw new Error('Missing CLI PE import descriptor terminator');
}

export function prepareWindowsComponents(targetDirectory = process.env.CARGO_TARGET_DIR) {
  assert.equal(process.platform, 'win32', 'Windows component packaging requires Windows');
  assert.equal(process.arch, 'x64', 'Component setup is supported on Windows x64');
  assert(targetDirectory, 'CARGO_TARGET_DIR is required');
  const directory = path.resolve(targetDirectory);
  const relative = path.relative(tauri, directory);
  assert(relative && !relative.startsWith('..') && !path.isAbsolute(relative),
    'Bundle overlay must stay in a project-local Cargo target directory');
  const executable = path.join(directory, 'release/giveaway-scout-cli.exe');
  assert(fs.lstatSync(executable).isFile(), 'Build the release CLI before packaging');
  verifyWindowsCliImports(fs.readFileSync(executable));
  const desktop = path.join(directory, 'release/giveaway-scout.exe');
  assert(fs.lstatSync(desktop).isFile(), 'Build the GPUI binary before packaging');
  verifyWindowsCliImports(fs.readFileSync(desktop));
  const version = JSON.parse(fs.readFileSync(path.join(tauri, 'tauri.conf.json'), 'utf8')).version;
  assert.equal(execFileSync(executable, ['--version'], { encoding: 'utf8', windowsHide: true }).trim(),
    `giveaway-scout-cli ${version}`, 'CLI and setup versions differ');
  const config = path.join(directory, 'components-bundle.conf.json');
  fs.writeFileSync(config, JSON.stringify(windowsComponentsOverlay(executable), null, 2) + '\n');
  return config;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  assert.equal(process.argv.length, 2, 'No arguments expected; set CARGO_TARGET_DIR');
  console.log(prepareWindowsComponents());
}
