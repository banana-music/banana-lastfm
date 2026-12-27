import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import {spawnSync} from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const MAKE_INDEX = path.join(ROOT, 'tools', 'make-index.mjs');
const SIGN_INDEX = path.join(ROOT, 'tools', 'sign-index.mjs');
const VERSION = JSON.parse(fs.readFileSync(path.join(ROOT, 'addon.json'), 'utf8')).version;
const TAG = 'v' + VERSION;
const PRIV_PREFIX = Buffer.from('302e020100300506032b657004220420', 'hex');

function makeKeypair() {
  const seed = crypto.randomBytes(32);
  const priv = crypto.createPrivateKey({key: Buffer.concat([PRIV_PREFIX, seed]), format: 'der', type: 'pkcs8'});
  const pub = crypto.createPublicKey(priv);
  const spki = pub.export({format: 'der', type: 'spki'});
  const pubRaw = spki.subarray(spki.length - 32);
  return {seed, pub, pubRaw};
}

function stage(dir, manifestOverrides = {}, exeBytes = Buffer.from([0x4d, 0x5a, 0x90, 0x00])) {
  const base = JSON.parse(fs.readFileSync(path.join(ROOT, 'addon.json'), 'utf8'));
  const manifest = {...base, ...manifestOverrides};
  fs.mkdirSync(path.join(dir, 'bin'), {recursive: true});
  fs.writeFileSync(path.join(dir, 'addon.json'), JSON.stringify(manifest, null, 2) + '\n');
  fs.writeFileSync(path.join(dir, 'bin', 'banana-lastfm.exe'), exeBytes);
}

function workflow(name) {
  return fs.readFileSync(path.join(ROOT, '.github', 'workflows', name), 'utf8').replaceAll('\r\n', '\n');
}

function runNode(script, args, extraEnv = {}) {
  const env = {...process.env};
  delete env.GITHUB_REF_NAME;
  delete env.BANANA_ADDON_SIGNING_KEY;
  delete env.BANANA_ADDON_PUBLIC_KEY;
  for (const [k, v] of Object.entries(extraEnv)) {
    if (v === undefined) delete env[k];
    else env[k] = v;
  }
  return spawnSync(process.execPath, [script, ...args], {cwd: ROOT, env, encoding: 'utf8'});
}

test('make-index writes valid schema 1 index and rejects wrong id, bad version, tag mismatch, and oversize files', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'banana-lfm-tools-'));
  try {
    const okDir = path.join(tmp, 'ok');
    stage(okDir);
    const ok = runNode(MAKE_INDEX, [okDir, TAG]);
    assert.equal(ok.status, 0, ok.stderr);
    const idx = JSON.parse(fs.readFileSync(path.join(okDir, 'banana-addon.json'), 'utf8'));
    assert.equal(idx.schema, 1);
    assert.equal(idx.id, 'lastfm');
    assert.equal(idx.version, VERSION);
    assert.equal(idx.files.length, 2);
    for (const file of idx.files) {
      const bytes = fs.readFileSync(path.join(okDir, file.path));
      assert.equal(file.size, bytes.length);
      assert.equal(file.sha256, crypto.createHash('sha256').update(bytes).digest('hex'));
    }

    const mismatch = runNode(MAKE_INDEX, [okDir, 'v9.9.9']);
    assert.notEqual(mismatch.status, 0);
    assert.match(mismatch.stderr, /does not match/);

    const badIdDir = path.join(tmp, 'bad-id');
    stage(badIdDir, {id: 'other-addon'});
    const badId = runNode(MAKE_INDEX, [badIdDir, TAG]);
    assert.notEqual(badId.status, 0);
    assert.match(badId.stderr, /id must be lastfm/);

    const badVerDir = path.join(tmp, 'bad-ver');
    stage(badVerDir, {version: '0.1.0 bad'});
    const badVer = runNode(MAKE_INDEX, [badVerDir]);
    assert.notEqual(badVer.status, 0);
    assert.match(badVer.stderr, /version must be/);

    const bigDir = path.join(tmp, 'big');
    stage(bigDir);
    fs.truncateSync(path.join(bigDir, 'bin', 'banana-lastfm.exe'), 64 * 1024 * 1024 + 1);
    const big = runNode(MAKE_INDEX, [bigDir, TAG]);
    assert.notEqual(big.status, 0);
    assert.match(big.stderr, /exceeds 64 MiB/);
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
});

test('sign-index verifies matching key (hex and base64), rejects missing public key with flag, and rejects wrong public key', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'banana-lfm-sign-'));
  try {
    stage(tmp);
    const mk = runNode(MAKE_INDEX, [tmp, TAG]);
    assert.equal(mk.status, 0, mk.stderr);

    const indexPath = path.join(tmp, 'banana-addon.json');
    const sigHexPath = path.join(tmp, 'hex.sig');
    const sigB64Path = path.join(tmp, 'b64.sig');
    const {seed, pub, pubRaw} = makeKeypair();
    const wrong = makeKeypair();

    // Missing public key fails when --require-public-key is set.
    const missingPub = runNode(SIGN_INDEX, [indexPath, sigHexPath, '--require-public-key'], {
      BANANA_ADDON_SIGNING_KEY: seed.toString('hex'),
    });
    assert.notEqual(missingPub.status, 0);
    assert.match(missingPub.stderr, /BANANA_ADDON_PUBLIC_KEY is required/);
    assert.equal(fs.existsSync(sigHexPath), false);

    // Wrong public key fails and writes no signature.
    const wrongPub = runNode(SIGN_INDEX, [indexPath, sigHexPath, '--require-public-key'], {
      BANANA_ADDON_SIGNING_KEY: seed.toString('hex'),
      BANANA_ADDON_PUBLIC_KEY: wrong.pubRaw.toString('hex'),
    });
    assert.notEqual(wrongPub.status, 0);
    assert.match(wrongPub.stderr, /does not match BANANA_ADDON_PUBLIC_KEY/);
    assert.equal(fs.existsSync(sigHexPath), false);

    // Matching key passes in hex and base64 formats and verifies with the public key.
    const okHex = runNode(SIGN_INDEX, [indexPath, sigHexPath, '--require-public-key'], {
      BANANA_ADDON_SIGNING_KEY: seed.toString('hex'),
      BANANA_ADDON_PUBLIC_KEY: pubRaw.toString('hex'),
    });
    assert.equal(okHex.status, 0, okHex.stderr);

    const okB64 = runNode(SIGN_INDEX, [indexPath, sigB64Path, '--require-public-key'], {
      BANANA_ADDON_SIGNING_KEY: seed.toString('base64'),
      BANANA_ADDON_PUBLIC_KEY: pubRaw.toString('base64'),
    });
    assert.equal(okB64.status, 0, okB64.stderr);

    const indexBytes = fs.readFileSync(indexPath);
    const sigHex = fs.readFileSync(sigHexPath);
    const sigB64 = fs.readFileSync(sigB64Path);
    assert.equal(sigHex.length, 64);
    assert.equal(sigHex.equals(sigB64), true);
    assert.equal(crypto.verify(null, indexBytes, pub, sigHex), true);
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
});

test('the Windows index keeps its exact bytes, with and without the macOS files beside it', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'banana-lfm-windows-'));
  try {
    stage(tmp);
    const sha256 = name => crypto.createHash('sha256').update(fs.readFileSync(path.join(tmp, name))).digest('hex');
    const expected = `{
  "schema": 1,
  "id": "lastfm",
  "version": "${VERSION}",
  "files": [
    {
      "asset": "banana-lastfm.exe",
      "path": "bin/banana-lastfm.exe",
      "size": 4,
      "sha256": "${sha256('bin/banana-lastfm.exe')}"
    },
    {
      "asset": "addon.json",
      "path": "addon.json",
      "size": ${fs.statSync(path.join(tmp, 'addon.json')).size},
      "sha256": "${sha256('addon.json')}"
    }
  ]
}
`;
    const windows = path.join(tmp, 'banana-addon.json');
    const alone = runNode(MAKE_INDEX, [tmp, TAG]);
    assert.equal(alone.status, 0, alone.stderr);
    assert.equal(fs.readFileSync(windows, 'utf8'), expected);

    // The macOS index does not touch it, and it comes out the same with the macOS files there.
    fs.writeFileSync(path.join(tmp, 'bin', 'banana-lastfm-macos'), 'a macOS program');
    const macos = runNode(MAKE_INDEX, [tmp, TAG, '--macos']);
    assert.equal(macos.status, 0, macos.stderr);
    assert.equal(fs.readFileSync(windows, 'utf8'), expected);
    fs.rmSync(windows);
    const beside = runNode(MAKE_INDEX, [tmp, TAG]);
    assert.equal(beside.status, 0, beside.stderr);
    assert.equal(fs.readFileSync(windows, 'utf8'), expected);
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
});

test('--macos writes its own index, and a manifest that is addon.json with only the program changed', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'banana-lfm-macos-'));
  try {
    const lf = fs.readFileSync(path.join(ROOT, 'addon.json'), 'utf8').replaceAll('\r\n', '\n');
    // The release job checks the repository out on Windows, where the lines end in CRLF.
    for (const [name, source] of [['lf', lf], ['crlf', lf.replaceAll('\n', '\r\n')]]) {
      const dir = path.join(tmp, name);
      stage(dir);
      fs.writeFileSync(path.join(dir, 'addon.json'), source);
      fs.writeFileSync(path.join(dir, 'bin', 'banana-lastfm-macos'), 'a macOS program');
      const made = runNode(MAKE_INDEX, [dir, TAG, '--macos']);
      assert.equal(made.status, 0, made.stderr);

      assert.equal(fs.readFileSync(path.join(dir, 'addon.json'), 'utf8'), source);
      const manifest = fs.readFileSync(path.join(dir, 'addon-macos.json'), 'utf8');
      assert.equal(manifest, source.replace('/banana-lastfm.exe"', '/banana-lastfm"'));
      const expected = JSON.parse(source);
      expected.provider.executable = 'bin/banana-lastfm';
      assert.deepEqual(JSON.parse(manifest), expected);

      const listed = (asset, target, staged) => {
        const bytes = fs.readFileSync(path.join(dir, staged));
        const sha256 = crypto.createHash('sha256').update(bytes).digest('hex');
        return {asset, path: target, size: bytes.length, sha256};
      };
      assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dir, 'banana-addon-macos.json'), 'utf8')), {
        schema: 1,
        id: 'lastfm',
        version: VERSION,
        files: [
          listed('banana-lastfm-macos', 'bin/banana-lastfm', 'bin/banana-lastfm-macos'),
          listed('addon-macos.json', 'addon.json', 'addon-macos.json'),
        ],
      });
    }
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
});

test('--macos refuses a missing or oversize program, another tag and a manifest without the Windows program', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'banana-lfm-refuse-'));
  try {
    const program = path.join(tmp, 'bin', 'banana-lastfm-macos');
    const refused = (why, extraEnv) => {
      const run = runNode(MAKE_INDEX, [tmp, '--macos'], extraEnv);
      assert.notEqual(run.status, 0);
      assert.match(run.stderr, why);
      assert.equal(fs.existsSync(path.join(tmp, 'banana-addon-macos.json')), false);
    };
    stage(tmp);
    refused(/staged file is missing: bin\/banana-lastfm-macos/);
    fs.writeFileSync(program, 'a macOS program');
    refused(/tag v9\.9\.9 does not match/, {GITHUB_REF_NAME: 'v9.9.9'});
    fs.truncateSync(program, 64 * 1024 * 1024 + 1);
    refused(/exceeds 64 MiB/);
    fs.writeFileSync(program, 'a macOS program');
    const {provider} = JSON.parse(fs.readFileSync(path.join(ROOT, 'addon.json'), 'utf8'));
    stage(tmp, {provider: {...provider, executable: 'bin/another.exe'}});
    refused(/provider\.executable must be bin\/banana-lastfm\.exe/);
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
});

test('the licence list covers both programs', () => {
  const list = fs.readFileSync(path.join(ROOT, 'THIRD-PARTY-LICENSES.txt'), 'utf8').replaceAll('\r\n', '\n');
  assert.match(list.split('\n')[0], /for Windows and macOS$/);
  // One that only the macOS program has.
  assert.match(list, /^libc \d/m);
  for (const name of ['ci.yml', 'release.yml']) {
    for (const step of [
      '--filter-platform x86_64-pc-windows-msvc > target/windows.json\n',
      '--filter-platform aarch64-apple-darwin > target/macos.json\n',
      'licenses.mjs target/windows.json target/macos.json THIRD-PARTY-LICENSES.txt --check\n',
    ]) {
      assert.ok(workflow(name).includes(step), `${name} checks the licences of both programs: ${step}`);
    }
  }
});

test('a release has both systems or nothing, each with a signed list', () => {
  const signing = workflow('release.yml').split('\n  release:\n')[1];
  assert.match(signing, /^ {4}needs: \[build, build-macos\]$/m);
  // With one of these, the release could go on after a build that failed.
  assert.doesNotMatch(workflow('release.yml'), /^ {4,}(if|continue-on-error):/m);
  for (const list of ['banana-addon.json', 'banana-addon-macos.json']) {
    const sign = `\n        run: node tools/sign-index.mjs dist/${list} dist/${list}.sig --require-public-key\n`;
    assert.ok(signing.includes(sign), `${list} is signed and checked`);
  }
  const upload = signing.split('\n').map(line => line.trim()).find(line => line.startsWith('gh release create '));
  // The notes after the title name a file too.
  const assets = upload.split(' --title ')[0].split(' ');
  for (const asset of [
    'dist/bin/banana-lastfm.exe',
    'dist/addon.json',
    'dist/banana-addon.json',
    'dist/banana-addon.json.sig',
    'dist/bin/banana-lastfm-macos',
    'dist/addon-macos.json',
    'dist/banana-addon-macos.json',
    'dist/banana-addon-macos.json.sig',
    'THIRD-PARTY-LICENSES.txt',
  ]) {
    assert.ok(assets.includes(asset), `the release has ${asset}`);
  }
});

test('only the steps that build a program get the key and secret of Last.fm, and they fail without them', () => {
  assert.ok(!workflow('ci.yml').includes('secrets.'), 'CI builds without them');
  const steps = workflow('release.yml').split(/\n(?= {6}- )/).filter(step => step.includes('LASTFM_'));
  const names = steps.map(step => step.trim().split('\n')[0]);
  assert.deepEqual(names, ['- name: Build release executable', '- name: Build the program for macOS and check it']);
  for (const step of steps) {
    assert.match(step, /^ {10}BANANA_LASTFM_API_KEY: \$\{\{ secrets\.LASTFM_API_KEY \}\}$/m);
    assert.match(step, /^ {10}BANANA_LASTFM_SECRET: \$\{\{ secrets\.LASTFM_SHARED_SECRET \}\}$/m);
    assert.match(step, /'LASTFM_API_KEY and LASTFM_SHARED_SECRET must be set'/);
  }
  // The one for macOS can also run here. It ends before it builds, and without a PATH it could not build anything either.
  if (process.platform === 'win32') return;
  const script = steps[1].split('\n        run: |\n')[1].replace(/^ {10}/gm, '');
  const [key, secret] = [{BANANA_LASTFM_API_KEY: 'a'}, {BANANA_LASTFM_SECRET: 'b'}];
  for (const env of [{}, key, secret, {...key, BANANA_LASTFM_SECRET: ''}, {...secret, BANANA_LASTFM_API_KEY: ''}]) {
    // macOS Bash can read .bashrc when stdin is a socket. Keep its output out of this test.
    const run = spawnSync('/bin/bash', ['--norc', '-e', '-c', script], {cwd: ROOT, env: {...env, PATH: ''}, encoding: 'utf8'});
    assert.equal(run.stderr, 'LASTFM_API_KEY and LASTFM_SHARED_SECRET must be set\n');
    assert.equal(run.status, 1);
  }
});
