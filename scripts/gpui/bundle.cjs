// node bundle.cjs <reference-directory> <output-file.html> [new-reports/gpui]
// Input: screens.json (ordered [{ id, label, group, note? }]) and
// {tauri,gpui}/{en,ru}-{1100x740,960x600,760x600}-<id>.png
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');
const assert = require('node:assert/strict');

const engines = ['tauri', 'gpui'];
const languages = ['en', 'ru'];
const sizes = ['1100x740', '960x600', '760x600'];
const signature = Buffer.from('89504e470d0a1a0a', 'hex');

function checkPng(data, width, height, file) {
  function check(condition, reason) {
    if (!condition) throw new Error(file + ' — ' + reason);
  }
  check(data.subarray(0, 8).equals(signature), 'invalid PNG signature');
  let pixels = false, end = false;
  for (let offset = 8; offset < data.length;) {
    check(offset + 12 <= data.length, 'incomplete PNG chunk');
    const length = data.readUInt32BE(offset);
    const type = data.toString('ascii', offset + 4, offset + 8);
    const crcOffset = offset + length + 8;
    check(crcOffset + 4 <= data.length, 'truncated ' + type);
    check(zlib.crc32(data.subarray(offset + 4, crcOffset)) === data.readUInt32BE(crcOffset), 'invalid CRC of ' + type);
    if (offset === 8) {
      check(type === 'IHDR' && length === 13, 'invalid IHDR');
      const w = data.readUInt32BE(offset + 8), h = data.readUInt32BE(offset + 12);
      check(w === width && h === height, 'expected ' + width + 'x' + height + ', got ' + w + 'x' + h);
    } else {
      check(type !== 'IHDR', 'duplicate IHDR');
    }
    if (type === 'IDAT' && length) pixels = true;
    if (type === 'IEND') {
      check(length === 0 && crcOffset + 4 === data.length, 'invalid IEND');
      end = true;
    }
    offset = crcOffset + 4;
  }
  check(pixels && end, 'missing IDAT or IEND');
}
function catalog(dir) {
  const input = JSON.parse(fs.readFileSync(path.join(__dirname, 'screens.json'), 'utf8').replace(/^\uFEFF/, ''));
  assert(Array.isArray(input) && input.length, 'screens.json must contain a nonempty array');
  const used = new Set();
  return input.map(({ id, label, group, note = '' }, n) => {
    assert(typeof id === 'string' && /^[a-z0-9][a-z0-9_-]*$/i.test(id), 'Invalid screen id at position ' + n);
    assert(!used.has(id.toLowerCase()), 'Duplicate screen id: ' + id);
    used.add(id.toLowerCase());
    assert([label, group].every(v => typeof v === 'string' && v.trim()) && typeof note === 'string', 'Invalid text for ' + id);
    return { id, label: label.trim(), group: group.trim(), note: note.trim() };
  });
}
function build(directory, output) {
  const dir = path.resolve(directory);
  const target = path.resolve(output);
  const template = path.join(__dirname, 'pair-view.html');
  assert(/\.html?$/i.test(target) && template.toLowerCase() !== target.toLowerCase(), 'Choose a separate HTML output path');
  const source = fs.readFileSync(template, 'utf8');
  const parts = source.split('<!-- EMBED_COMPARISON -->');
  assert.equal(parts.length, 2, 'Expected one embed marker');
  const screens = catalog(dir);
  const frames = [];
  let pairs = 0;
  for (const screen of screens) {
    for (const lang of languages) {
      for (const size of sizes) {
        const [width, height] = size.split('x').map(Number);
        const name = [lang, size, screen.id].join('-') + '.png';
        for (const engine of engines) {
          const file = engine === "gpui" && process.argv[4] ? path.join(process.argv[4],name) : path.join(dir,engine,name);
          const png = fs.readFileSync(file);
          checkPng(png, width, height, file);
          frames.push('<script type="application/octet-stream" id="png-' + pairs + '-' + engine + '">' + png.toString('base64') + '</script>');
        }
        pairs++;
      }
    }
  }
  const meta = JSON.stringify({ screens, languages, sizes, pairs }).replaceAll('<', '\\u003c');
  const header = '<script type="application/json" id="catalog">' + meta + '</script>';
  // Validate every required input before touching the destination. Also avoid
  // leaving a truncated previous comparison if the write is interrupted.
  const temp = target + '.' + process.pid + '.' + Date.now() + '.tmp';
  const fd = fs.openSync(temp, 'wx');
  try {
    try {
      for (const block of [parts[0], header, ...frames, parts[1]]) fs.writeFileSync(fd, block + '\n');
    } finally { fs.closeSync(fd); }
    fs.renameSync(temp, target);
  } catch (error) {
    fs.unlinkSync(temp);
    throw error;
  }
  console.log(target);
  console.log(screens.length + ' screens, ' + pairs + ' complete pairs, ' + frames.length + ' PNG files, ' + fs.statSync(target).size + ' bytes');
}
if (![4,5].includes(process.argv.length)) throw Error('Usage: node bundle.cjs <reference-directory> <output-file.html> [new-reports/gpui]');
build(process.argv[2], process.argv[3]);
