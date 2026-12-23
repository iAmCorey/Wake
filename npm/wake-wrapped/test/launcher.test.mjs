// Runs the real launcher in a copy of the repo's layout, with the network, the picture
// viewer and wake-cli replaced by stand-ins. Nothing here goes online.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { allBuilds, buildFor, version } from '../lib/builds.mjs';

const here = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const PRINTED = `Saved my wake (1).png

Share it: https://x.com/intent/post?text=My%202026%20AI%20Wrapped%2C%20made%20with%20Wake.%0A%0Ahttps%3A%2F%2Fwake.cool
Made with Wake · https://wake.cool
`;
const mine = buildFor(process.platform, process.arch);

// Loaded before the launcher: serves downloads from RELEASE and writes what happened to LOG
const PRELOAD = `
import cp from 'node:child_process';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import https from 'node:https';
import { syncBuiltinESMExports } from 'node:module';
import path from 'node:path';
import { Readable } from 'node:stream';
const { RELEASE, LOG, PLATFORM } = process.env;
const log = (line) => fs.appendFileSync(LOG, line + '\\n');
const served = (url) => path.join(RELEASE, path.basename(String(url)));
if (PLATFORM) for (const [i, key] of ['platform', 'arch'].entries()) {
  Object.defineProperty(process, key, { value: PLATFORM.split('-')[i] });
}
// Like GitHub: the address of a file answers with a redirect to where it is kept
https.get = (url, options, answer) => {
  const request = new EventEmitter();
  const reply = (statusCode, headers, body) => answer(Object.assign(Readable.from(body), { statusCode, headers }));
  setImmediate(() => {
    if (!fs.existsSync(RELEASE)) return request.emit('error', new Error('getaddrinfo ENOTFOUND github.com'));
    if (!fs.existsSync(served(url))) return reply(404, {}, ['Not Found']);
    if (!String(url).startsWith('https://assets.test/')) {
      log('get ' + url);
      return reply(302, { location: 'https://assets.test/' + path.basename(url) }, []);
    }
    const file = fs.readFileSync(served(url));
    reply(200, { 'content-length': String(file.length) }, [file]);
  });
  return request;
};
const { spawn } = cp;
cp.spawn = (command, args, options) => {
  if (command === 'curl') {
    log('curl ' + options.env.https_proxy + (args.join(' ').includes('proxy.test') ? ' (on its command line)' : ''));
    fs.copyFileSync(served(args.at(-1)), args[args.indexOf('--output') + 1]);
  } else if (['open', 'xdg-open', 'explorer.exe'].includes(command)) {
    log('open ' + args[0]);
    // Not a process: the launcher leaves the viewer running, and Windows won't delete a
    // folder (the test's own, afterwards) while a process started in it is alive
    return Object.assign(new EventEmitter(), { unref() {} });
  } else {
    return spawn(command, args, options);
  }
  return spawn(process.execPath, ['-e', ''], options);
};
syncBuiltinESMExports();
`;

// Every stand-in wake-cli is Node running the file `wrapped` of the current folder
const WRAPPED = `
const args = process.argv.slice(2);
if (args.includes('--fail')) { console.error('wake-cli: no'); process.exit(2); }
if (args.includes('--help')) { console.log('USAGE'); process.exit(0); }
if (args.includes('--wait')) { console.error('waiting'); setTimeout(() => process.exit(3), 5000); } // nobody stopped it
else {
console.error('args ' + JSON.stringify(args));
console.log('Saved your 2026 to ' + process.cwd() + '/my wake (1).png (1,234 sessions across 56 days).');
}
`;
const standIn = process.platform === 'win32' ? readFileSync(process.execPath) : `#!/bin/sh\nexec "${process.execPath}" "$@"\n`;

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

function setUp(t) {
  const root = realpathSync(mkdtempSync(path.join(tmpdir(), 'npm-wake-wrapped-test-')));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const at = (...parts) => path.join(root, ...parts);
  for (const dir of ['home', 'out', 'release', 'crates/wake-core/assets/fonts']) mkdirSync(at(dir), { recursive: true });
  for (const dir of ['bin', 'lib', 'scripts', 'package.json']) cpSync(path.join(here, dir), at('npm/wake-wrapped', dir), { recursive: true });
  writeFileSync(at('LICENSE'), 'license');
  writeFileSync(at('crates/wake-core/assets/fonts/OFL.txt'), 'font license');
  writeFileSync(at('out/wrapped'), WRAPPED);
  writeFileSync(at('preload.mjs'), PRELOAD);

  const command = (script, args, env) => [
    ['--import', pathToFileURL(at('preload.mjs')).href, at('npm/wake-wrapped', script), ...args],
    {
      cwd: at('out'),
      encoding: 'utf8',
      // from scratch, so that this computer's proxy settings stay out
      env: {
        ...(process.platform === 'win32' && { SystemRoot: process.env.SystemRoot, TEMP: process.env.TEMP }),
        HOME: at('home'), USERPROFILE: at('home'), LOCALAPPDATA: at('home'), DISPLAY: ':0',
        RELEASE: at('release'), LOG: at('log'), ...env,
      },
    },
  ];
  const node = (script, args, env) => {
    rmSync(at('log'), { force: true });
    const done = spawnSync(process.execPath, ...command(script, args, env));
    const log = existsSync(at('log')) ? readFileSync(at('log'), 'utf8').trim().split('\n') : [];
    return { code: done.status, out: done.stdout, err: done.stderr, log };
  };
  const publish = () => {
    const pack = node('scripts/prepack.mjs', []);
    assert.equal(pack.code, 0, pack.err);
  };
  const release = (name, bytes) => {
    writeFileSync(at('release', name), bytes);
    writeFileSync(at('release', `${name}.sha256`), `${sha256(bytes)}  ${name}\n`);
  };
  const cached = () => readdirSync(at('home'), { recursive: true, withFileTypes: true }).filter((f) => f.isFile()).map((f) => f.name);
  for (const name of allBuilds) release(name, name === mine ? standIn : `not for this computer: ${name}`);
  // Still running when this returns
  const start = (args, env) => spawn(process.execPath, ...command('bin/wake-wrapped.mjs', args, env));
  return { at, cached, publish, prepack: () => node('scripts/prepack.mjs', []), run: (args = [], env = {}) => node('bin/wake-wrapped.mjs', args, env), start };
}

test('downloads once, passes arguments on, opens the picture, prints a link to share it', (t) => {
  const { at, cached, publish, run } = setUp(t);
  publish();
  const picture = `${at('out')}/my wake (1).png`;
  const first = run(['--style', 'orbit']);
  assert.deepEqual([first.code, first.err, first.out], [0, 'args ["--style","orbit"]\n', PRINTED]);
  assert.equal(first.log.length, 2);
  assert.match(first.log[0], new RegExp(`^get https://github.com/iAmCorey/Wake/releases/download/v[\\d.]+/${mine}$`));
  assert.equal(first.log[1], `open ${picture}`);
  assert.deepEqual(cached(), [mine]);

  assert.deepEqual(run().log, [`open ${picture}`], 'the second run downloads nothing');

  // a damaged copy is fetched again
  for (const file of readdirSync(at('home'), { recursive: true }).filter((f) => f.endsWith(mine))) writeFileSync(at('home', file), 'damaged');
  assert.equal(run().log.length, 2);
});

test('a file that changed after publishing is deleted without being run', (t) => {
  const { at, cached, publish, run } = setUp(t);
  publish();
  // whoever can replace the build can replace the .sha256 next to it
  writeFileSync(at('release', mine), `${standIn}#`);
  writeFileSync(at('release', `${mine}.sha256`), sha256(`${standIn}#`));
  const { code, out, err } = run();
  assert.deepEqual([code, out], [1, '']);
  assert.match(err, /does not match its checksum.*https:\/\/wake\.cool/);
  assert.deepEqual(cached(), []);
});

test('says so when it cannot download', (t) => {
  const { at, cached, publish, run } = setUp(t);
  publish();
  rmSync(at('release', mine));
  let { code, err } = run();
  assert.equal(code, 1);
  assert.match(err, /Could not download.*404.*https:\/\/wake\.cool/);
  rmSync(at('release'), { recursive: true });
  ({ code, err } = run());
  assert.equal(code, 1);
  assert.match(err, /Could not download.*ENOTFOUND.*https:\/\/wake\.cool/);
  assert.deepEqual(cached(), []);
});

test('says so where Wake has no build', (t) => {
  const { run } = setUp(t);
  const { code, err, log } = run([], { PLATFORM: 'freebsd-x64' });
  assert.equal(code, 1);
  assert.match(err, /no build for freebsd on x64.*https:\/\/wake\.cool/);
  assert.deepEqual(log, []);
});

test('downloads through a proxy when one is set', (t) => {
  const { publish, run } = setUp(t);
  publish();
  // The proxy can carry a password, and command lines can be read by others on the computer
  const { code, log } = run([], { HTTPS_PROXY: 'http://me:secret@proxy.test:1' });
  assert.equal(code, 0);
  assert.equal(log[0], 'curl http://me:secret@proxy.test:1');
});

// A terminal's Ctrl-C goes to wake-cli as well; an editor's stop button may not
test('a stop sent to the launcher alone stops wake-cli too', { skip: process.platform === 'win32', timeout: 30_000 }, async (t) => {
  const { start } = setUp(t);
  const launcher = start(['--wait'], { WAKE_WRAPPED_CLI: process.execPath });
  t.after(() => launcher.kill('SIGKILL'));
  await once(launcher.stderr, 'data'); // wake-cli is running
  launcher.kill('SIGINT');
  const [code] = await once(launcher, 'close');
  assert.equal(code, 130);
});

test('without a picture there is nothing to open and nothing to say', (t) => {
  const { run } = setUp(t);
  const local = { WAKE_WRAPPED_CLI: process.execPath };
  assert.deepEqual(run(['--fail'], local), { code: 2, out: '', err: 'wake-cli: no\n', log: [] });
  assert.deepEqual(run(['--help'], local), { code: 0, out: 'USAGE\n', err: '', log: [] });
});

test('the release workflow uploads every build the launcher can ask for', () => {
  const workflow = readFileSync(path.join(here, '../../.github/workflows/release.yml'), 'utf8');
  for (const name of allBuilds) {
    const build = name.slice(`wake-cli-${version}-`.length);
    assert.ok(workflow.includes(build), build);
  }
});

test('packing needs a complete release that matches its own hashes', (t) => {
  const { at, prepack } = setUp(t);
  const sums = at('npm/wake-wrapped/checksums.json');
  assert.equal(prepack().code, 0);
  assert.deepEqual(Object.keys(JSON.parse(readFileSync(sums, 'utf8')).files), allBuilds);
  assert.ok(existsSync(at('npm/wake-wrapped/OFL.txt')) && existsSync(at('npm/wake-wrapped/LICENSE')));

  writeFileSync(at('release', allBuilds[1]), 'broken upload');
  assert.match(prepack().err, /does not match its \.sha256/);
  assert.ok(!existsSync(sums), 'no checksums from an earlier run stay behind');

  rmSync(at('release', allBuilds[1]));
  const { code, err } = prepack();
  assert.equal(code, 1);
  assert.match(err, /Can't pack wake-wrapped .*404/);
});
