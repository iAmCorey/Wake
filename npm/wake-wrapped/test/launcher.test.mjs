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
import { allBuilds, buildFor, isNewer, releaseOf, version, versionOf } from '../lib/builds.mjs';

const here = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const PRINTED = `Saved my wake (1).png

Share it: https://x.com/intent/post?text=My%202026%20AI%20Wrapped%2C%20made%20with%20Wake.%0A%0Ahttps%3A%2F%2Fwake.cool
Made with Wake · https://wake.cool
`;
const mineIn = (v) => buildFor(process.platform, process.arch, v);
const mine = mineIn();
/** A release that came out after this package was published, and its build for this computer */
const next = version.replace(/\d+$/, (patch) => Number(patch) + 1);
const newer = mineIn(next);
// What the stand-in for GitHub was asked
const ASKED = 'get https://github.com/iAmCorey/Wake/releases/latest';
const got = (name, v = version) => `get https://github.com/iAmCorey/Wake/releases/download/v${v}/${name}`;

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
// The tag in the file RELEASE/latest, as the page GitHub's /releases/latest redirects to
const newest = (url) => 'https://github.com/iAmCorey/Wake/releases/tag/' + fs.readFileSync(served(url), 'utf8');
// Like GitHub: the address of a file answers with a redirect to where it is kept
https.get = (url, options, answer) => {
  const request = new EventEmitter();
  const reply = (statusCode, headers, body) => answer(Object.assign(Readable.from(body), { statusCode, headers }));
  setImmediate(() => {
    if (!fs.existsSync(RELEASE)) return request.emit('error', new Error('getaddrinfo ENOTFOUND github.com'));
    if (!fs.existsSync(served(url))) return reply(404, {}, ['Not Found']);
    if (!String(url).startsWith('https://assets.test/')) {
      log('get ' + url);
      const location = String(url).endsWith('/releases/latest') ? newest(url) : 'https://assets.test/' + path.basename(url);
      return reply(302, { location }, []);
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
    if (args.includes('--head')) {
      const head = 'HTTP/1.1 200 Connection established\\r\\n\\r\\nHTTP/2 302\\r\\nlocation: ' + newest(args.at(-1)) + '\\r\\n';
      return spawn(process.execPath, ['-e', 'process.stdout.write(' + JSON.stringify(head) + ')'], options);
    }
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
  /** Which release GitHub calls the latest */
  const latest = (tag) => writeFileSync(at('release', 'latest'), tag);
  const cached = () => readdirSync(at('home'), { recursive: true, withFileTypes: true }).filter((f) => f.isFile()).map((f) => f.name).sort();
  for (const name of allBuilds) release(name, name === mine ? standIn : `not for this computer: ${name}`);
  latest(`v${version}`);
  /** A release newer than this package comes out, with its build for this computer */
  const releaseNext = () => {
    release(newer, standIn);
    latest(`v${next}`);
  };
  /** Spoils the kept copy of a build */
  const damage = (name) => {
    for (const file of readdirSync(at('home'), { recursive: true }).filter((f) => f.endsWith(name))) writeFileSync(at('home', file), 'damaged');
  };
  const picture = `${at('out')}/my wake (1).png`;
  // Still running when this returns
  const start = (args, env) => spawn(process.execPath, ...command('bin/wake-wrapped.mjs', args, env));
  return { at, cached, damage, latest, picture, publish, release, releaseNext, prepack: () => node('scripts/prepack.mjs', []), run: (args = [], env = {}) => node('bin/wake-wrapped.mjs', args, env), start };
}

test('downloads once, passes arguments on, opens the picture, prints a link to share it', (t) => {
  const { cached, damage, picture, publish, run } = setUp(t);
  publish();
  const first = run(['--style', 'orbit']);
  assert.deepEqual([first.code, first.err, first.out], [0, 'args ["--style","orbit"]\n', PRINTED]);
  assert.deepEqual(first.log, [ASKED, got(mine), `open ${picture}`]);
  assert.deepEqual(cached(), [mine]);

  assert.deepEqual(run().log, [ASKED, `open ${picture}`], 'the second run downloads nothing');

  damage(mine);
  assert.deepEqual(run().log, first.log, 'a damaged copy is fetched again');
});

test('runs the newest release, not the one it was published with', (t) => {
  const { cached, damage, picture, publish, releaseNext, run } = setUp(t);
  publish();
  assert.equal(run().code, 0);
  assert.deepEqual(cached(), [mine]);

  releaseNext();
  const first = run(['--style', 'flow']);
  assert.deepEqual([first.code, first.err, first.out], [0, 'args ["--style","flow"]\n', PRINTED]);
  assert.deepEqual(first.log, [ASKED, got(`${newer}.sha256`, next), got(newer, next), `open ${picture}`]);
  assert.deepEqual(cached(), [newer, `${newer}.sha256`], 'the older build does not pile up');

  assert.deepEqual(run().log, [ASKED, `open ${picture}`], 'the second run downloads nothing');

  damage(newer);
  assert.deepEqual(run().log, first.log, 'a damaged copy is fetched again');
});

test('while a new release is still uploading, runs the one it was published with', (t) => {
  const { cached, latest, publish, run } = setUp(t);
  publish();
  latest(`v${next}`); // the release is there, its files are not yet
  const { code, out, err } = run();
  assert.deepEqual([code, out], [0, PRINTED]);
  assert.ok(err.includes(`Wake ${next} is out, but it could not be downloaded (the server answered 404). Running an earlier version.`), err);
  assert.deepEqual(cached(), [mine]);
});

test('a newer build that does not match the hash on its release is not run', (t) => {
  const { at, cached, publish, releaseNext, run } = setUp(t);
  publish();
  releaseNext();
  writeFileSync(at('release', newer), `${standIn}#`);
  const { code, out, err } = run();
  assert.deepEqual([code, out], [0, PRINTED]);
  assert.match(err, /does not match its checksum.*Running an earlier version/);
  assert.deepEqual(cached(), [mine]);
});

test('without an answer from GitHub, runs the newest one it fetched before', (t) => {
  const { at, cached, picture, publish, releaseNext, run } = setUp(t);
  publish();
  releaseNext();
  assert.equal(run().code, 0);

  rmSync(at('release'), { recursive: true });
  const offline = run();
  assert.deepEqual([offline.code, offline.log], [0, [`open ${picture}`]]);
  assert.deepEqual(cached(), [newer, `${newer}.sha256`]);
});

test('a latest release that is older, or not a plain version, changes nothing', (t) => {
  const { cached, latest, publish, release, run } = setUp(t);
  publish();
  for (const tag of ['v0.0.1', `v${next}-beta.1`, 'nightly']) {
    release(mineIn(tag.slice(1)), standIn);
    latest(tag);
    const { code, log } = run();
    assert.equal(code, 0, tag);
    assert.ok(!log.some((line) => line.includes(tag)), `${tag}: ${log}`);
    assert.deepEqual(cached(), [mine], tag);
  }
});

test('reads versions out of file names and release pages, and tells which is newer', () => {
  assert.equal(versionOf(newer), next);
  assert.equal(versionOf(`${newer}.sha256`), next);
  for (const name of ['latest', 'wake-cli-nightly-linux-amd64', `x${newer}`]) assert.equal(versionOf(name), undefined, name);

  assert.equal(releaseOf('https://github.com/iAmCorey/Wake/releases/tag/v0.12.3'), '0.12.3');
  for (const page of ['', 'https://github.com/iAmCorey/Wake/releases/tag/v0.12.3-beta.1', 'https://github.com/iAmCorey/Wake/releases/tag/nightly', 'https://github.com/iAmCorey/Wake/releases']) {
    assert.equal(releaseOf(page), undefined, page);
  }

  for (const [a, b] of [['0.11.10', '0.11.9'], ['0.12.0', '0.11.99'], ['1.0.0', '0.99.99']]) {
    assert.ok(isNewer(a, b) && !isNewer(b, a), `${a} > ${b}`);
  }
  assert.ok(!isNewer(version, version));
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
  assert.match(err, /Could not get Wake's command line tool: the server answered 404\..*https:\/\/wake\.cool/);
  rmSync(at('release'), { recursive: true });
  ({ code, err } = run());
  assert.equal(code, 1);
  assert.match(err, /Could not get.*ENOTFOUND.*https:\/\/wake\.cool/);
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
  const { cached, publish, releaseNext, run } = setUp(t);
  publish();
  // The proxy can carry a password, and command lines can be read by others on the computer
  const proxy = { HTTPS_PROXY: 'http://me:secret@proxy.test:1' };
  const curl = 'curl http://me:secret@proxy.test:1';
  const first = run([], proxy);
  assert.equal(first.code, 0);
  assert.deepEqual(first.log.slice(0, -1), [curl, curl], 'asks which release is the newest, then downloads');

  // and so does a release newer than this package
  releaseNext();
  const second = run([], proxy);
  assert.equal(second.code, 0, second.err);
  assert.deepEqual(second.log.slice(0, -1), [curl, curl, curl]);
  assert.deepEqual(cached(), [newer, `${newer}.sha256`]);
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
