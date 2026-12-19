import assert from 'node:assert/strict';
import { test } from 'node:test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { assertGuestIdentity, loadFrozenStage, verifyWithReleaseTool, createFixtureHandler,
  manifestPath, legacyManifestPath, modes } from './update-fixture-server.mjs';

const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const script = fileURLToPath(new URL('./update-fixture-server.mjs', import.meta.url));
const verifier = process.env.GIVEAWAY_SCOUT_TEST_RELEASE_VERIFIER;

const filenameFor = version => `Giveaway Scout_${version}_x64-setup.exe`;
const packageFor = version => Buffer.from(`Ephemeral signed fixture for ${version}, never an installer.`);
const encode = value => Buffer.from(value).toString('base64');

// Sign only synthetic fixtures with process-local keys. The optional Rust
// integration test independently verifies both Minisign packet formats.
function signed(version, legacy) {
  const filename = filenameFor(version);
  const bytes = packageFor(version);
  const algorithm = legacy ? 'Ed' : 'SL';
  const { publicKey, privateKey } = generateKeyPairSync(legacy ? 'ed25519' : 'slh-dsa-sha2-128s');
  const keyId = Buffer.alloc(8, legacy ? 0x34 : 0x35);
  const raw = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
  const packet = (kind, data) => encode(Buffer.concat([Buffer.from(kind), keyId, data]));
  const key = encode(`untrusted comment: ephemeral test key\n${packet(algorithm, raw)}\n`);
  let trusted = `timestamp:0\tfile:${filename}\tversion:${version}`;
  if (!legacy) trusted += '\ttarget:windows-x86_64\tproduct:giveaway-scout';
  const digest = createHash(legacy ? 'blake2b512' : 'sha256').update(bytes).digest();
  const withComment = data => Buffer.concat([data, Buffer.from(trusted)]);
  const dataSignature = legacy ? sign(null, digest, privateKey)
    : sign(null, withComment(digest), { key: privateKey, context: Buffer.from('minisign') });
  const lines = ['untrusted comment: ephemeral test signature', packet(legacy ? 'ED' : 'SL', dataSignature),
    `trusted comment: ${trusted}`];
  if (legacy) lines.push(encode(sign(null, withComment(dataSignature), privateKey)));
  const signature = encode(lines.join('\n') + '\n');
  const hosted = filename.replaceAll(' ', '.');
  const url = `https://github.com/gogolevmatvey/giveaway-scout/releases/download/v${version}/${hosted}`;
  return { filename, hosted, bytes, key, signature, platform: { url, signature } };
}

function fixture(version = '1.2.3', expired = false) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'giveaway-scout-update-fixture-test-'));
  const { filename, hosted, bytes, key, signature, platform } = signed(version, false);
  const issued = version === '1.5.0';
  const later = version === '1.5.1';
  const manifest = { version, notes: 'Local fixture',
    pub_date: later ? (expired ? '2020-02-29T12:00:00Z' : '2020-02-29T11:59:59Z') : '2020-01-01T00:00:00Z',
    platforms: { 'windows-x86_64': platform } };
  const report = { schemaVersion: 2, releaseProfile: 'windows-x64', version, updaterPublicKeySha256: hash(key),
    updaterSignaturesVerified: true, files: [{ target: 'windows-x86_64', filename, downloadFilename: hosted,
      size: bytes.length, sha256: hash(bytes) }] };
  if (later) report.bridgePublishedAt = '2020-01-31T12:00:00Z';
  fs.mkdirSync(path.join(root, 'packages'));
  fs.writeFileSync(path.join(root, 'packages', hosted), bytes);
  fs.writeFileSync(path.join(root, 'packages', hosted + '.slh-dsa.sig'), signature);
  fs.writeFileSync(path.join(root, 'updater.pub'), key);
  let legacyPublicKey;
  if (issued || (later && !expired)) {
    const old = signed('1.5.0', true);
    const legacy = { version: '1.5.0', notes: 'Local fixture', pub_date: '2020-01-01T00:00:00Z',
      platforms: { 'windows-x86_64': old.platform } };
    const legacyBytes = JSON.stringify(legacy, null, 2) + (later ? '\n' : '');
    fs.writeFileSync(path.join(root, 'latest.json'), legacyBytes);
    legacyPublicKey = path.join(root, 'legacy.pub');
    fs.writeFileSync(legacyPublicKey, old.key);
    if (issued) fs.writeFileSync(path.join(root, 'packages', old.hosted + '.sig'), old.signature);
    else {
      fs.mkdirSync(path.join(root, 'legacy'));
      fs.writeFileSync(path.join(root, 'legacy', old.hosted), old.bytes);
    }
    report.legacy = { version: '1.5.0', manifestSha256: hash(legacyBytes), updaterPublicKeySha256: hash(old.key),
      packageSha256: hash(old.bytes), downloadFilename: old.hosted,
      packagePath: (issued ? 'packages/' : 'legacy/') + old.hosted };
  }
  const save = () => {
    const current = JSON.stringify(manifest, null, 2);
    report.manifestSha256 = hash(current);
    fs.writeFileSync(path.join(root, 'latest-v2.json'), current);
    fs.writeFileSync(path.join(root, 'verification.json'), JSON.stringify(report, null, 2));
    return { inputDirectory: root, expectedVersion: version,
      expectedManifestSha256: hash(current), legacyPublicKey,
      expectedVerificationSha256: hash(fs.readFileSync(path.join(root, 'verification.json'))), publicKey: path.join(root, 'updater.pub') };
  };
  return { root, filename, hosted, bytes, manifest, report, save, options: save(),
    clean: () => fs.rmSync(root, { recursive: true, force: true }) };
}

function request(stage, url, { mode = 'normal', method = 'GET', host = 'github.com' } = {}) {
  let status, headers, body;
  const events = [];
  createFixtureHandler(stage, { mode, record: event => events.push(event) })(
    { url, method, headers: { host } },
    { writeHead: (s, h) => { status = s; headers = h; }, end: bytes => { body = bytes; } });
  return { status, headers, body, events };
}

test('normal fixture preserves the exact frozen production bytes and HEAD size', () => {
  const f = fixture();
  try {
    const stage = loadFrozenStage(f.options);
    for (const [url, bytes] of [[manifestPath, stage.manifestBytes], [stage.packagePath, f.bytes],
      [stage.packagePath + '.slh-dsa.sig', stage.signatureBytes]]) {
      const result = request(stage, url);
      assert.equal(result.status, 200);
      assert.deepEqual(result.body, bytes);
      assert.equal(result.headers['content-length'], bytes.length);
      assert.equal(result.headers['cache-control'], 'no-store');
      assert.equal(result.events.length, 1);
      assert.equal(request(stage, url, { method: 'HEAD' }).body, undefined);
    }
    fs.writeFileSync(path.join(f.root, 'packages', f.hosted), 'changed after loading');
    assert.deepEqual(request(stage, stage.packagePath).body, f.bytes);
    assert.throws(() => loadFrozenStage(f.options), /hash mismatch/);
  } finally { f.clean(); }
});

test('v1.5.0 serves separate manifest and signature routes for one setup', () => {
  const f = fixture('1.5.0');
  try {
    const stage = loadFrozenStage(f.options);
    assert.ok(stage.signatureBytes.length > 8192 && stage.signatureBytes.length <= 16384);
    assert.equal(stage.legacy.packagePath, stage.packagePath);
    assert.equal(request(stage, stage.packagePath).events[0].channel, 'shared');
    assert.deepEqual(request(stage, stage.packagePath + '.sig').body, stage.legacy.signatureBytes);
    assert.deepEqual(request(stage, stage.packagePath + '.slh-dsa.sig').body, stage.signatureBytes);
    const mode = 'legacy-in-v2';
    const old = request(stage, legacyManifestPath, { mode });
    assert.equal(old.events[0].channel, 'legacy');
    assert.deepEqual(old.body, stage.legacy.manifestBytes);
    const invalid = request(stage, legacyManifestPath, { mode: 'invalid-signature' });
    assert.notEqual(JSON.parse(invalid.body).platforms['windows-x86_64'].signature, stage.legacy.signatureBytes.toString());
    const altered = request(stage, manifestPath, { mode });
    assert.equal(altered.events[0].channel, 'v2');
    assert.equal(JSON.parse(altered.body).platforms['windows-x86_64'].signature, stage.legacy.signatureBytes.toString());
    assert.deepEqual(request(stage, manifestPath).body, stage.manifestBytes);
    assert.throws(() => loadFrozenStage({ ...f.options, legacyPublicKey: undefined }), /own public key/);
    assert.throws(() => loadFrozenStage({ ...f.options, legacyPublicKey: f.options.publicKey }), /Invalid Minisign/);
    fs.writeFileSync(path.join(f.root, 'packages', f.hosted + '.sig'), 'tampered');
    assert.throws(() => loadFrozenStage(f.options), /Detached signature/);
  } finally { f.clean(); }
});

test('the bridge serves the original release independently of the current one and then disappears', () => {
  const f = fixture('1.5.1');
  const expired = fixture('1.5.1', true);
  try {
    const stage = loadFrozenStage(f.options);
    assert.notEqual(stage.legacy.packagePath, stage.packagePath);
    assert.deepEqual(request(stage, legacyManifestPath).body, fs.readFileSync(path.join(f.root, 'latest.json')));
    assert.deepEqual(request(stage, stage.legacy.packagePath).body, packageFor('1.5.0'));
    assert.deepEqual(request(stage, stage.packagePath).body, packageFor('1.5.1'));
    assert.equal(request(stage, stage.packagePath + '.sig').status, 404);
    assert.equal(request(stage, stage.legacy.packagePath + '.slh-dsa.sig').status, 404);
    const after = loadFrozenStage(expired.options);
    for (const url of [legacyManifestPath, stage.legacy.packagePath, stage.legacy.packagePath + '.sig']) {
      assert.equal(request(after, url).status, 404);
    }
    assert.equal(request(after, manifestPath).status, 200);
    fs.writeFileSync(path.join(f.root, f.report.legacy.packagePath), 'changed');
    assert.throws(() => loadFrozenStage(f.options), /hash mismatch/);
    fs.writeFileSync(path.join(f.root, f.report.legacy.packagePath), packageFor('1.5.0'));
    fs.appendFileSync(path.join(f.root, 'latest.json'), '\n');
    assert.throws(() => loadFrozenStage(f.options), /hash mismatch/);
    fs.writeFileSync(path.join(f.root, 'latest.json'), stage.legacy.manifestBytes);
    f.report.legacy.packagePath = 'legacy/../../unexpected';
    assert.throws(() => loadFrozenStage(f.save()), /original Windows x64/);
  } finally { f.clean(); expired.clean(); }
});

test('a pinned SLH-DSA sidecar cannot exceed the client limit even when duplicated in the manifest', () => {
  const f = fixture();
  try {
    const signature = 'A'.repeat(16_385);
    f.manifest.platforms['windows-x86_64'].signature = signature;
    fs.writeFileSync(path.join(f.root, 'packages', f.hosted + '.slh-dsa.sig'), signature);
    assert.throws(() => loadFrozenStage(f.save()), /bounded regular file/);
  } finally { f.clean(); }
});

test('only exact allowlisted paths, GitHub host and GET/HEAD are served; logs omit raw URLs', () => {
  const f = fixture();
  try {
    const stage = loadFrozenStage(f.options);
    for (const url of ['/', '/private-config.json', '/../../private-config.json', '/%2e%2e/latest.json',
      `${manifestPath}?access_token=TOP_SECRET`, `${stage.packagePath}/..`, `https://github.com${manifestPath}`]) {
      const result = request(stage, url);
      assert.equal(result.status, 404);
      assert.equal(JSON.stringify(result.events).includes('TOP_SECRET'), false);
      assert.equal(result.events[0].route, 'rejected');
    }
    assert.equal(request(stage, manifestPath, { host: 'other.example' }).status, 421);
    assert.equal(request(stage, manifestPath, { method: 'POST' }).status, 405);
    assert.equal(request(stage, manifestPath, { host: 'github.com:443' }).status, 200);
  } finally { f.clean(); }
});

test('explicit negative modes are deterministic and normal mode remains frozen', () => {
  const f = fixture();
  try {
    const stage = loadFrozenStage(f.options);
    assert.equal(request(stage, manifestPath, { mode: 'manifest-503' }).status, 503);
    assert.equal(request(stage, stage.packagePath, { mode: 'package-503' }).status, 503);
    assert.equal(request(stage, manifestPath, { mode: 'manifest-oversize' }).headers['content-length'], 1024 * 1024 + 1);
    assert.equal(request(stage, stage.packagePath, { mode: 'package-oversize' }).headers['content-length'], 256 * 1024 * 1024 + 1);
    assert.notEqual(JSON.parse(request(stage, manifestPath, { mode: 'invalid-signature' }).body).platforms['windows-x86_64'].signature,
      stage.manifest.platforms['windows-x86_64'].signature);
    assert.equal(request(stage, stage.packagePath, { mode: 'truncated-package' }).body.length, f.bytes.length - 1);
    assert.deepEqual(request(stage, manifestPath).body, stage.manifestBytes);
    assert.throws(() => createFixtureHandler(stage, { mode: 'unknown' }), /Unknown fixture mode/);
    assert.equal(modes.length, 9);
    assert.equal(Object.hasOwn(JSON.parse(request(stage, manifestPath,
      { mode: 'missing-signature' }).body).platforms['windows-x86_64'], 'signature'), false);
    assert.throws(() => createFixtureHandler(stage, { mode: 'legacy-in-v2' }), /legacy signature/);
  } finally { f.clean(); }
});

test('hash pins, version, filenames, public key and exact production URL are mandatory', () => {
  const f = fixture();
  try {
    assert.throws(() => loadFrozenStage({ ...f.options, expectedVersion: '1.2.4' }));
    assert.throws(() => loadFrozenStage({ ...f.options, expectedManifestSha256: 'a'.repeat(64) }));
    assert.throws(() => loadFrozenStage({ ...f.options, expectedVerificationSha256: 'A'.repeat(64) }));
    const original = structuredClone(f.manifest);
    for (const url of [original.platforms['windows-x86_64'].url.replace('https:', 'http:'),
      original.platforms['windows-x86_64'].url + '?token=secret',
      original.platforms['windows-x86_64'].url.replace('github.com', 'example.invalid'),
      original.platforms['windows-x86_64'].url.replace('/v1.2.3/', '/v1.2.4/')]) {
      f.manifest.platforms['windows-x86_64'].url = url;
      assert.throws(() => loadFrozenStage(f.save()), /exact production/);
    }
    Object.assign(f.manifest, original);
    f.report.files[0].downloadFilename = '../outside.exe';
    assert.throws(() => loadFrozenStage(f.save()), /filename/);
    f.report.files[0].downloadFilename = f.hosted;
    f.report.updaterPublicKeySha256 = '0'.repeat(64);
    assert.throws(() => loadFrozenStage(f.save()), /fingerprint/);
    fs.writeFileSync(path.join(f.root, 'INCOMPLETE'), 'incomplete');
    assert.throws(() => loadFrozenStage(f.save()), /Incomplete/);
  } finally { f.clean(); }
});

test('VM identity guard rejects physical hosts, wrong guest name/UUID and pre-Windows-11 guests', () => {
  const config = { computerName: os.hostname(), vmUuid: '12345678-abcd-1234-abcd-123456789abc' };
  const identity = { manufacturer: 'Microsoft Corporation', model: 'Virtual Machine', computerName: os.hostname(),
    vmUuid: config.vmUuid, productType: 1, buildNumber: '26200' };
  assert.doesNotThrow(() => assertGuestIdentity(identity, config));
  for (const change of [{ model: 'Surface' }, { manufacturer: 'Other' }, { computerName: 'OTHER-GUEST' },
    { vmUuid: '12345678-abcd-1234-abcd-123456789abd' }, { productType: 3 }, { buildNumber: '19045' }]) {
    assert.throws(() => assertGuestIdentity({ ...identity, ...change }, config), /guest name and UUID/);
  }
  assert.throws(() => assertGuestIdentity(identity, { ...config, vmUuid: '00000000-0000-0000-0000-000000000000' }));
});

test('inspection is read-only and does not start a listener or create TLS files', () => {
  const f = fixture();
  try {
    const before = fs.readdirSync(f.root).sort();
    const run = spawnSync(process.execPath, [script, '--input-directory', f.root, '--expected-version', '1.2.3',
      '--expected-manifest-sha256', f.options.expectedManifestSha256, '--expected-verification-sha256', f.options.expectedVerificationSha256,
      '--public-key', f.options.publicKey, '--release-verifier', f.options.publicKey,
      '--expected-verifier-sha256', hash(fs.readFileSync(f.options.publicKey)), '--inspect-only'], { encoding: 'utf8' });
    assert.equal(run.status, 0, run.stderr);
    assert.deepEqual(fs.readdirSync(f.root).sort(), before);
    assert.equal(JSON.parse(run.stdout).cryptographicVerificationPerformed, false);
    assert.equal(run.stdout.includes('PRIVATE'), false);
  } finally { f.clean(); }
});

test('the offline verifier rechecks the bridge, the archived package and the exact expiry boundary',
  { skip: !verifier && 'Set GIVEAWAY_SCOUT_TEST_RELEASE_VERIFIER to an existing checked verifier.' }, () => {
    const pin = hash(fs.readFileSync(verifier));
    for (const [version, expired] of [['1.5.0', false], ['1.5.1', false], ['1.5.1', true]]) {
      const f = fixture(version, expired);
      try {
        const stage = loadFrozenStage(f.options);
        assert.doesNotThrow(() => verifyWithReleaseTool(stage, verifier, pin));
        if (version === '1.5.1' && !expired) {
          stage.legacy.packageBytes = Buffer.from('altered');
          assert.throws(() => verifyWithReleaseTool(stage, verifier, pin), /rejected/);
        }
        if (expired) {
          stage.report.bridgePublishedAt = '2020-01-31T12:00:01Z';
          assert.throws(() => verifyWithReleaseTool(stage, verifier, pin), /rejected/);
        }
      } finally { f.clean(); }
    }
  });

test('existing project verifier authenticates package and signed version/filename; altered bytes are refused',
  { skip: !verifier && 'Set GIVEAWAY_SCOUT_TEST_RELEASE_VERIFIER to an existing checked verifier; no Rust build is performed.' }, () => {
    const f = fixture();
    try {
      const stage = loadFrozenStage(f.options);
      const pin = hash(fs.readFileSync(verifier));
      assert.doesNotThrow(() => verifyWithReleaseTool(stage, verifier, pin));
      f.manifest.notes_by_language = { en: '# Update', ru: '# Обновление' };
      const localized = loadFrozenStage(f.save());
      assert.doesNotThrow(() => verifyWithReleaseTool(localized, verifier, pin));
      assert.deepEqual(request(localized, manifestPath).body, localized.manifestBytes);
      assert.throws(() => verifyWithReleaseTool({ ...stage, packageBytes: Buffer.from('altered') }, verifier, pin), /rejected/);
      assert.throws(() => verifyWithReleaseTool({ ...stage, manifest: { ...stage.manifest, version: '1.2.4' } }, verifier, pin), /rejected/);
      assert.throws(() => verifyWithReleaseTool({ ...stage, signedFilename: 'Giveaway Scout_1.2.4_x64-setup.exe' }, verifier, pin), /rejected/);
      assert.throws(() => verifyWithReleaseTool(stage, verifier, '0'.repeat(64)), /hash mismatch/);
    } finally { f.clean(); }
  });
