// Guest-only HTTPS fixture. This does not change application endpoints or policy.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import https from 'node:https';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { parseArgs, isDeepStrictEqual } from 'node:util';
import { pathToFileURL } from 'node:url';
import { endpoint, legacyEndpoint, publicKey, legacyPublicKey, repository } from './prepare-github-updates.mjs';

export const manifestPath = new URL(endpoint).pathname;
export const legacyManifestPath = new URL(legacyEndpoint).pathname;
export const modes = Object.freeze(['normal', 'manifest-503', 'package-503',
  'manifest-oversize', 'package-oversize', 'invalid-signature', 'truncated-package',
  'missing-signature', 'legacy-in-v2']);
const maximumSignatureBytes = 16 * 1024;
const maximumPackageBytes = 256 * 1024 * 1024;
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

function requireValue(condition, message) { if (!condition) throw new Error(message); }
function checkedHash(value) {
  requireValue(typeof value === 'string' && /^[a-f0-9]{64}$/.test(value), 'Expected a lowercase SHA256 pin.');
  return value;
}
function readRegular(filename, maximum) {
  const stat = fs.lstatSync(filename);
  requireValue(stat.isFile() && !stat.isSymbolicLink() && stat.size <= maximum, 'Expected a bounded regular file.');
  const bytes = fs.readFileSync(filename);
  requireValue(bytes.length <= maximum, 'Input exceeded its size limit.');
  return bytes;
}
function pinnedFile(filename, maximum, pin) {
  const bytes = readRegular(filename, maximum);
  requireValue(sha256(bytes) === checkedHash(pin), 'Frozen input hash mismatch.');
  return bytes;
}
function portableName(value) {
  requireValue(typeof value === 'string' && /^[A-Za-z0-9][A-Za-z0-9 ._-]*$/.test(value)
    && path.basename(value) === value && !value.endsWith(' ') && !value.endsWith('.'), 'Invalid package filename.');
  return value;
}

export function assertGuestIdentity(identity, config) {
  requireValue(identity.manufacturer === 'Microsoft Corporation' && identity.model === 'Virtual Machine'
    && identity.computerName?.toLowerCase() === config.computerName?.toLowerCase()
    && identity.computerName?.toLowerCase() === os.hostname().toLowerCase()
    && /^[0-9a-f-]{36}$/i.test(config.vmUuid) && !/^(0|-)+$/.test(config.vmUuid)
    && !/^(f|-)+$/i.test(config.vmUuid) && identity.vmUuid?.toLowerCase() === config.vmUuid.toLowerCase()
    && identity.productType === 1 && Number(identity.buildNumber) >= 22000,
  'Expected Windows 11 Hyper-V guest name and UUID do not match.');
}

function verifyRunningGuest(config) {
  const command = '$s=Get-CimInstance Win32_ComputerSystem; $p=Get-CimInstance Win32_ComputerSystemProduct; '
    + '$o=Get-CimInstance Win32_OperatingSystem; @{manufacturer=$s.Manufacturer; model=$s.Model; '
    + 'computerName=$s.Name; vmUuid=$p.UUID; productType=$o.ProductType; buildNumber=$o.BuildNumber}|ConvertTo-Json -Compress';
  const result = spawnSync('powershell.exe', ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', command],
    { encoding: 'utf8', windowsHide: true, timeout: 30_000, maxBuffer: 16_384 });
  requireValue(!result.error && result.status === 0, 'Cannot verify Windows VM identity.');
  assertGuestIdentity(JSON.parse(result.stdout.replace(/^\uFEFF/, '')), config);
}

function packageDirectory(root, directory) {
  const resolved = path.join(root, directory);
  const stat = fs.lstatSync(resolved);
  requireValue(stat.isDirectory() && !stat.isSymbolicLink(), 'Package directory symlinks are refused.');
  return resolved;
}

function readSignature(directory, name, platform) {
  const bytes = readRegular(path.join(directory, name), maximumSignatureBytes);
  requireValue(bytes.length > 0 && typeof platform.signature === 'string'
    && bytes.equals(Buffer.from(platform.signature)), 'Detached signature must equal the exact frozen manifest signature.');
  return bytes;
}

function loadLegacyStage(root, report, options, currentPackage) {
  const issued = report.version === '1.5.0';
  const record = report.legacy;
  if (!record) {
    requireValue(!issued && !options.legacyPublicKey && !fs.existsSync(path.join(root, 'latest.json')),
      'Unexpected or missing legacy channel.');
    return undefined;
  }
  requireValue(options.legacyPublicKey, 'The legacy channel needs its own public key.');
  const key = legacyPublicKey(readRegular(options.legacyPublicKey, 8192).toString('utf8'));
  requireValue(sha256(key) === record.updaterPublicKeySha256, 'Legacy public key fingerprint mismatch.');
  const manifestBytes = pinnedFile(path.join(root, 'latest.json'), 1024 * 1024, record.manifestSha256);
  const manifest = JSON.parse(manifestBytes);
  const platform = manifest.platforms?.['windows-x86_64'];
  const downloadFilename = 'Giveaway.Scout_1.5.0_x64-setup.exe';
  const directory = issued ? 'packages' : 'legacy';
  const url = `https://github.com/${repository}/releases/download/v1.5.0/${downloadFilename}`;
  requireValue(record.version === '1.5.0' && manifest.version === record.version
    && record.downloadFilename === downloadFilename && record.packagePath === `${directory}/${downloadFilename}`
    && platform?.url === url && Object.keys(manifest.platforms).length === 1,
  'Expected the original Windows x64 v1.5.0 setup and exact GitHub URL.');
  const packages = packageDirectory(root, directory);
  const packageBytes = issued ? currentPackage
    : pinnedFile(path.join(packages, downloadFilename), maximumPackageBytes, record.packageSha256);
  requireValue(packageBytes.length > 0 && sha256(packageBytes) === checkedHash(record.packageSha256),
    'Legacy setup hash mismatch.');
  requireValue(typeof platform.signature === 'string' && platform.signature.length > 0
    && Buffer.byteLength(platform.signature) <= maximumSignatureBytes, 'Invalid legacy signature size.');
  // Later releases only carry the original manifest. Its verified signature
  // is the sidecar served by the fixed v1.5.0 GitHub URL.
  const signatureBytes = issued ? readSignature(packages, `${downloadFilename}.sig`, platform)
    : Buffer.from(platform.signature);
  return { manifestBytes, manifest, packageBytes, signatureBytes, key, packagePath: new URL(url).pathname };
}

// Pins come from the frozen release record, independently of the mounted input.
// Files are held in memory after verification: later changes cannot change a response.
export function loadFrozenStage(options) {
  const root = fs.realpathSync(options.inputDirectory);
  requireValue(fs.lstatSync(root).isDirectory(), 'Expected a release snapshot directory.');
  requireValue(!fs.existsSync(path.join(root, 'INCOMPLETE')), 'Incomplete release snapshot.');
  requireValue(/^\d+\.\d+\.\d+$/.test(options.expectedVersion), 'Expected a stable release version.');
  const manifestBytes = pinnedFile(path.join(root, 'latest-v2.json'), 1024 * 1024, options.expectedManifestSha256);
  const verificationBytes = pinnedFile(path.join(root, 'verification.json'), 1024 * 1024, options.expectedVerificationSha256);
  const manifest = JSON.parse(manifestBytes.toString('utf8'));
  const report = JSON.parse(verificationBytes.toString('utf8'));
  requireValue(manifest.version === options.expectedVersion && report.version === manifest.version
    && report.schemaVersion === 2 && report.releaseProfile === 'windows-x64'
    && report.manifestSha256 === options.expectedManifestSha256
    && report.updaterSignaturesVerified === true && report.files?.length === 1,
  'Expected an already verified Windows x64 release-tools snapshot.');
  const file = report.files[0];
  const signedFilename = `Giveaway Scout_${manifest.version}_x64-setup.exe`;
  requireValue(file.target === 'windows-x86_64' && file.filename === signedFilename,
    'Unexpected signed filename or target.');
  const downloadFilename = portableName(file.downloadFilename);
  requireValue([signedFilename, signedFilename.replaceAll(' ', '.')].includes(downloadFilename), 'Unexpected hosted filename.');
  const platform = manifest.platforms?.['windows-x86_64'];
  requireValue(platform && Object.keys(manifest.platforms).length === 1, 'Expected one Windows manifest platform.');
  const expectedUrl = `https://github.com/${repository}/releases/download/v${manifest.version}/${encodeURIComponent(downloadFilename)}`;
  requireValue(platform.url === expectedUrl, 'Package URL must be the exact production GitHub release path.');
  const packages = packageDirectory(root, 'packages');
  const packageBytes = pinnedFile(path.join(packages, downloadFilename), maximumPackageBytes, file.sha256);
  requireValue(packageBytes.length > 0 && packageBytes.length === file.size, 'Package size mismatch.');
  const signatureBytes = readSignature(packages, `${downloadFilename}.slh-dsa.sig`, platform);
  const key = publicKey(readRegular(options.publicKey, 8192).toString('utf8'));
  requireValue(sha256(key) === report.updaterPublicKeySha256, 'Updater public key fingerprint mismatch.');
  const legacy = loadLegacyStage(root, report, options, packageBytes);
  if (report.version === '1.5.0') requireValue(legacy.packagePath === new URL(expectedUrl).pathname,
    'Both v1.5.0 signatures must identify the same setup.');
  return { root, manifestBytes, verificationBytes, manifest, report, packageBytes, signatureBytes, legacy,
    signedFilename, downloadFilename, key, packagePath: new URL(expectedUrl).pathname };
}

// The Rust verifier authenticates both channels and enforces the expiration
// date using the recorded v1.5.0 publication time. No signing key enters this guest.
export function verifyWithReleaseTool(stage, executable, expectedSha256) {
  pinnedFile(executable, 64 * 1024 * 1024, expectedSha256);
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'giveaway-scout-fixture-verification-'));
  try {
    fs.writeFileSync(path.join(temporary, stage.signedFilename), stage.packageBytes, { flag: 'wx' });
    fs.writeFileSync(path.join(temporary, 'package.sig'), stage.signatureBytes, { flag: 'wx' });
    fs.writeFileSync(path.join(temporary, 'updater.pub'), stage.key, { flag: 'wx' });
    const input = { releaseProfile: 'windows-x64', version: stage.manifest.version,
      previousVersion: '0.0.0', notes: stage.manifest.notes, pubDate: stage.manifest.pub_date,
      artifacts: [{ target: 'windows-x86_64', path: stage.signedFilename, signaturePath: 'package.sig',
        url: stage.manifest.platforms['windows-x86_64'].url }] };
    if (Object.hasOwn(stage.manifest, 'notes_by_language')) {
      input.notesByLanguage = stage.manifest.notes_by_language;
    }
    const extra = [];
    if (stage.report.bridgePublishedAt) input.bridge = { publishedAt: stage.report.bridgePublishedAt };
    if (stage.legacy) {
      const { legacy } = stage;
      const oldKeyPath = path.join(temporary, 'legacy.pub');
      fs.writeFileSync(oldKeyPath, legacy.key, { flag: 'wx' });
      extra.push('--legacy-public-key', oldKeyPath);
      if (stage.manifest.version === '1.5.0') {
        fs.writeFileSync(path.join(temporary, 'legacy.sig'), legacy.signatureBytes, { flag: 'wx' });
        input.artifacts[0].legacySignaturePath = 'legacy.sig';
      } else {
        requireValue(input.bridge, 'Missing the v1.5.0 publication time.');
        fs.writeFileSync(path.join(temporary, 'archive.json'), legacy.manifestBytes, { flag: 'wx' });
        fs.writeFileSync(path.join(temporary, 'archive.exe'), legacy.packageBytes, { flag: 'wx' });
        input.bridge.archive = { manifestPath: 'archive.json', manifestSha256: stage.report.legacy.manifestSha256,
          packagePath: 'archive.exe' };
      }
    }
    fs.writeFileSync(path.join(temporary, 'release.json'), JSON.stringify(input), { flag: 'wx' });
    const output = path.join(temporary, 'verified');
    const result = spawnSync(executable, ['prepare', '--input', path.join(temporary, 'release.json'),
      '--public-key', path.join(temporary, 'updater.pub'), '--output', output, ...extra],
    { encoding: 'utf8', timeout: 120_000, windowsHide: true, maxBuffer: 16_384 });
    requireValue(!result.error && result.status === 0, 'Project release verifier rejected the frozen package.');
    const verified = JSON.parse(readRegular(path.join(output, 'latest-v2.json'), 1024 * 1024));
    requireValue(isDeepStrictEqual(verified, stage.manifest), 'Verifier output differs from frozen production manifest.');
    const original = path.join(output, 'latest.json');
    requireValue(stage.legacy ? readRegular(original, 1024 * 1024).equals(stage.legacy.manifestBytes)
      : !fs.existsSync(original), 'Verifier output differs from frozen legacy manifest.');
  } finally { fs.rmSync(temporary, { recursive: true, force: true }); }
}

export function createFixtureHandler(stage, { mode = 'normal', record = () => {} } = {}) {
  requireValue(modes.includes(mode), 'Unknown fixture mode.');
  requireValue(mode !== 'legacy-in-v2' || stage.legacy, 'A verified legacy signature is required.');
  const routes = new Map([
    [manifestPath, { route: 'manifest', channel: 'v2', bytes: stage.manifestBytes }],
    [stage.packagePath, { route: 'package', channel: stage.packagePath === stage.legacy?.packagePath ? 'shared' : 'v2',
      bytes: stage.packageBytes }],
    [`${stage.packagePath}.slh-dsa.sig`, { route: 'signature', channel: 'v2', bytes: stage.signatureBytes }],
  ]);
  if (stage.legacy) {
    const old = stage.legacy;
    routes.set(legacyManifestPath, { route: 'manifest', channel: 'legacy', bytes: old.manifestBytes });
    routes.set(`${old.packagePath}.sig`, { route: 'signature', channel: 'legacy', bytes: old.signatureBytes });
    if (old.packagePath !== stage.packagePath) {
      routes.set(old.packagePath, { route: 'package', channel: 'legacy', bytes: old.packageBytes });
    }
  }
  return (request, response) => {
    // Compare raw paths, without URL normalization or filesystem resolution.
    const source = routes.get(request.url);
    const route = source?.route ?? 'rejected';
    const channel = source?.channel;
    let status = 200;
    let bytes = source?.bytes;
    let declaredLength;
    if (!['github.com', 'github.com:443'].includes(request.headers.host)) status = 421;
    else if (!['GET', 'HEAD'].includes(request.method)) status = 405;
    else if (route === 'rejected') status = 404;
    else if (mode === `${route}-503`) status = 503;
    else if (mode === 'manifest-oversize' && route === 'manifest') declaredLength = 1024 * 1024 + 1;
    else if (mode === 'package-oversize' && route === 'package') declaredLength = maximumPackageBytes + 1;
    else if (route === 'manifest' && (mode === 'invalid-signature' || mode === 'missing-signature'
      || (channel === 'v2' && mode === 'legacy-in-v2'))) {
      const altered = structuredClone(channel === 'legacy' ? stage.legacy.manifest : stage.manifest);
      const platform = altered.platforms['windows-x86_64'];
      if (mode === 'missing-signature') delete platform.signature;
      else if (mode === 'legacy-in-v2') platform.signature = stage.legacy.signatureBytes.toString('utf8');
      else {
        // Keep the packet well-formed so the client reaches signature verification.
        const lines = Buffer.from(platform.signature, 'base64').toString('utf8').split('\n');
        const packet = Buffer.from(lines[1], 'base64');
        packet[packet.length - 1] ^= 1;
        lines[1] = packet.toString('base64');
        platform.signature = Buffer.from(lines.join('\n')).toString('base64');
      }
      bytes = Buffer.from(JSON.stringify(altered));
    } else if (mode === 'truncated-package' && route === 'package') bytes = bytes.subarray(0, bytes.length - 1);
    if (status !== 200) bytes = Buffer.from('Fixture request refused.\n');
    record({ at: new Date().toISOString(), route, channel, method: ['GET', 'HEAD'].includes(request.method) ? request.method : 'other',
      status, mode, bytes: request.method === 'HEAD' ? 0 : bytes.length });
    response.writeHead(status, { 'content-type': route === 'manifest' ? 'application/json' : 'application/octet-stream',
      'content-length': declaredLength ?? bytes.length, 'cache-control': 'no-store', connection: 'close' });
    response.end(request.method === 'HEAD' ? undefined : bytes);
  };
}

export async function main(args) {
  const { values } = parseArgs({ args, allowPositionals: false, options: {
    'input-directory': { type: 'string' }, 'expected-version': { type: 'string' },
    'expected-manifest-sha256': { type: 'string' }, 'expected-verification-sha256': { type: 'string' },
    'public-key': { type: 'string' }, 'legacy-public-key': { type: 'string' }, 'release-verifier': { type: 'string' },
    'expected-verifier-sha256': { type: 'string' }, 'private-config': { type: 'string' },
    mode: { type: 'string', default: 'normal' }, 'inspect-only': { type: 'boolean' },
  } });
  const stage = loadFrozenStage({ inputDirectory: values['input-directory'], expectedVersion: values['expected-version'],
    expectedManifestSha256: values['expected-manifest-sha256'], expectedVerificationSha256: values['expected-verification-sha256'],
    publicKey: values['public-key'], legacyPublicKey: values['legacy-public-key'] });
  requireValue(modes.includes(values.mode), 'Unknown fixture mode.');
  requireValue(values.mode !== 'legacy-in-v2' || stage.legacy, 'A verified legacy signature is required.');
  pinnedFile(values['release-verifier'], 64 * 1024 * 1024, values['expected-verifier-sha256']);
  if (values['inspect-only']) {
    console.log(JSON.stringify({ inspected: true, cryptographicVerificationPerformed: false,
      version: stage.manifest.version, manifestSha256: sha256(stage.manifestBytes), packageSha256: sha256(stage.packageBytes) }));
    return;
  }
  requireValue(process.platform === 'win32', 'Serving is restricted to a Windows test VM.');
  const config = JSON.parse(readRegular(values['private-config'], 16_384));
  requireValue(config.schemaVersion === 1 && config.guestGuardVerified === true
    && config.computerName?.toLowerCase() === os.hostname().toLowerCase()
    && /^[0-9a-f]{32}$/i.test(config.fixtureId), 'Invalid guest fixture configuration.');
  // The initializer supplies this configuration only after checking Hyper-V CIM
  // identity and an explicit -ExecuteInTestVm. It contains no updater private key.
  verifyRunningGuest(config);
  verifyWithReleaseTool(stage, values['release-verifier'], values['expected-verifier-sha256']);
  const directory = path.dirname(path.resolve(values['private-config']));
  const log = path.join(directory, 'requests.jsonl');
  const countsPath = path.join(directory, 'counts.json');
  const counts = { manifest: 0, package: 0, signature: 0, rejected: 0 };
  const record = event => {
    counts[event.route]++;
    fs.appendFileSync(log, JSON.stringify(event) + '\n', { mode: 0o600 });
    fs.writeFileSync(countsPath + '.tmp', JSON.stringify({ mode: values.mode, counts }), { mode: 0o600 });
    fs.renameSync(countsPath + '.tmp', countsPath);
  };
  fs.writeFileSync(log, '', { flag: 'wx', mode: 0o600 });
  fs.writeFileSync(countsPath, JSON.stringify({ mode: values.mode, counts }), { flag: 'wx', mode: 0o600 });
  const server = https.createServer({ pfx: readRegular(path.join(directory, 'github-test.pfx'), 64 * 1024),
    passphrase: config.pfxPassword, minVersion: 'TLSv1.2' }, createFixtureHandler(stage, { mode: values.mode, record }));
  server.headersTimeout = 10_000;
  server.requestTimeout = 30_000;
  server.on('tlsClientError', () => {}); // Never log credentials or raw URLs.
  fs.writeFileSync(path.join(directory, 'server-process.json'), JSON.stringify({ pid: process.pid,
    executable: process.execPath, privateConfig: path.resolve(values['private-config']) }), { flag: 'wx', mode: 0o600 });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen({ host: '127.0.0.1', port: 443, exclusive: true }, resolve);
  });
  console.log(JSON.stringify({ listening: '127.0.0.1:443', version: stage.manifest.version, mode: values.mode,
    manifestSha256: sha256(stage.manifestBytes), packageSha256: sha256(stage.packageBytes) }));
  const stop = () => { server.close(); server.closeAllConnections(); };
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main(process.argv.slice(2)).catch(() => {
    // Input files and private TLS configuration are deliberately never echoed.
    console.error('Update fixture failed. Check frozen inputs, verifier, guest identity and private TLS configuration.');
    process.exitCode = 1;
  });
}
