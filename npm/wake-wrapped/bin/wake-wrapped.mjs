#!/usr/bin/env node
// Runs `wake-cli wrapped` on a computer that may not have Wake: asks GitHub which Wake release
// is the newest, downloads its wake-cli once, runs it with the arguments given here, and opens
// the picture. Those are the only requests. When the newest release can't be had, the newest
// one fetched before runs, or the one this package was published with.
import { spawn } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync } from 'node:fs';
import { constants, homedir } from 'node:os';
import path from 'node:path';
import { LATEST, buildFor, downloadUrl, isNewer, releaseOf, version, versionOf } from '../lib/builds.mjs';
import { download, hashIn, redirectOf, sha256 } from '../lib/download.mjs';

const { env, platform } = process;
const SITE = 'https://wake.cool';
/** How long GitHub gets to name the newest release */
const LOOKUP_MS = 5000;

/** The build of release `v` for this computer; without `v`, of the release this package was
 *  published with */
const mine = (v) => buildFor(platform, process.arch, v);

/** A reason to stop that is already a full sentence */
class Stop extends Error {}

function cacheDir() {
  const home = homedir();
  const base =
    platform === 'darwin'
      ? path.join(home, 'Library', 'Caches')
      : platform === 'win32'
        ? env.LOCALAPPDATA || path.join(home, 'AppData', 'Local')
        : env.XDG_CACHE_HOME || path.join(home, '.cache');
  return path.join(base, 'wake-wrapped');
}

const cached = (name) => path.join(cacheDir(), name);

/** What is in the cache folder */
function everCached() {
  try {
    return readdirSync(cacheDir());
  } catch {
    return []; // nothing was ever fetched
  }
}

/** The hash this package was published with: a file replaced on that release afterwards
 *  doesn't match it. */
function publishedHash(name) {
  let sums;
  try {
    sums = JSON.parse(readFileSync(new URL('../checksums.json', import.meta.url), 'utf8'));
  } catch {
    // running from a checkout, or a broken install
  }
  if (sums?.version !== version || !sums.files[name]) {
    throw new Stop('This copy of wake-wrapped has no checksums, so it cannot check what it downloads.');
  }
  return sums.files[name];
}

const partials = new Set(); // downloads that haven't been checked yet
process.on('exit', () => partials.forEach((file) => rmSync(file, { force: true })));

/** Downloads `name` from its release into a file that is gone when this process ends */
async function fetched(name) {
  mkdirSync(cacheDir(), { recursive: true });
  const partial = cached(`${name}.${process.pid}.part`);
  partials.add(partial);
  await download(downloadUrl(name), partial);
  return partial;
}

/** Keeps a download that passed its check */
function keep(partial, name) {
  renameSync(partial, cached(name));
  partials.delete(partial);
  return cached(name);
}

/** The build `name` with the hash `expected`: the cached copy, or a fresh download */
async function checked(name, expected) {
  if (existsSync(cached(name)) && (await sha256(cached(name))) === expected) return cached(name);
  const partial = await fetched(name);
  if ((await sha256(partial)) !== expected) {
    throw new Error('the downloaded file does not match its checksum, so it was deleted without running it');
  }
  chmodSync(partial, 0o755);
  return keep(partial, name);
}

/** The build this package was published with */
async function published() {
  const expected = publishedHash(mine());
  return checked(mine(), expected).catch((e) => {
    throw new Stop(`Could not get Wake's command line tool: ${e.message}.`);
  });
}

/** A build fetched before from a release newer than this package, if it still has the hash
 *  that came with it */
async function kept(name) {
  try {
    if ((await sha256(cached(name))) === hashIn(cached(`${name}.sha256`))) return cached(name);
  } catch {
    // never fetched
  }
}

/** The build of `v`, a release newer than this package. Its hash can only come from the
 *  release itself, which catches a broken download but not a file replaced there. */
async function released(v) {
  const have = await kept(mine(v));
  if (have) return have;
  const sum = await fetched(`${mine(v)}.sha256`);
  const file = await checked(mine(v), hashIn(sum));
  keep(sum, `${mine(v)}.sha256`);
  return file;
}

/** The newest intact build fetched before from a release newer than this package */
async function newestKept() {
  const versions = everCached()
    .filter((name) => versionOf(name) && name === mine(versionOf(name)))
    .map(versionOf)
    .filter((v) => isNewer(v, version))
    .sort((a, b) => (isNewer(a, b) ? -1 : 1));
  for (const v of versions) {
    const file = await kept(mine(v));
    if (file) return file;
  }
}

/** Wake counts better with each release, so the newest one draws the picture, not the one
 *  this package happened to be published with. */
async function newest() {
  // undefined when GitHub doesn't say in time
  const latest = releaseOf(await redirectOf(LATEST, LOOKUP_MS).catch(() => ''));
  if (latest && !isNewer(latest, version)) return published();
  if (latest) {
    try {
      return await released(latest);
    } catch (e) {
      // its files are still being uploaded, or the download broke
      console.error(`Wake ${latest} is out, but it could not be downloaded (${e.message}). Running an earlier version.`);
    }
  }
  // Without that release, or without an answer: not back to an older Wake than last time
  return (await newestKept()) ?? published();
}

/** Every release would leave a build behind: only the one that runs stays */
function prune(file) {
  for (const name of everCached()) {
    const other = cached(name);
    // not a build, another run's unfinished download, or the build that runs and its hash
    if (!versionOf(name) || name.endsWith('.part') || other === file || other === `${file}.sha256`) continue;
    try {
      rmSync(other);
    } catch {
      // Windows keeps a file that is running
    }
  }
}

async function wakeCli() {
  if (env.WAKE_WRAPPED_CLI) return env.WAKE_WRAPPED_CLI; // a local build, for testing
  if (!mine()) throw new Stop(`Wake has no build for ${platform} on ${process.arch} yet.`);
  const file = await newest();
  prune(file);
  return file;
}

let child;
/** Resolves to how wake-cli ended and what it printed. */
function run(cli, args) {
  return new Promise((resolve, reject) => {
    child = spawn(cli, args, { stdio: ['inherit', 'pipe', 'inherit'] });
    const chunks = [];
    child.stdout.on('data', (chunk) => chunks.push(chunk));
    child.on('error', (e) => reject(new Stop(`Could not start ${cli}: ${e.message}.`)));
    child.on('close', (code, signal) => resolve({ code, signal, text: Buffer.concat(chunks).toString() }));
  });
}

/** Shows the picture in whatever opens pictures here. If that fails, it is still in this
 *  folder under the name printed below. */
function open(picture) {
  if (platform === 'linux' && !env.DISPLAY && !env.WAYLAND_DISPLAY) return; // no desktop
  const opener = { darwin: 'open', win32: 'explorer.exe' }[platform] ?? 'xdg-open';
  spawn(opener, [picture], { detached: true, stdio: 'ignore' })
    .on('error', () => {})
    .unref();
}

/** The sentence Wake's own Share on X button starts a post with: no numbers of yours in it. */
function shareLink(year) {
  const post = `My ${year} AI Wrapped, made with Wake.\n\n${SITE}`;
  return `https://x.com/intent/post?text=${encodeURIComponent(post)}`;
}

for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => {
    // Pass it on and end the way wake-cli ends. A terminal's Ctrl-C reaches wake-cli by itself;
    // an editor that stops only this process does not
    if (child) return child.kill(signal);
    process.exit(128 + constants.signals[signal]);
  });
}

try {
  if (Number(process.versions.node.split('.')[0]) < 18) {
    throw new Stop(`wake-wrapped needs Node.js 18 or newer; this is ${process.versions.node}.`);
  }
  const { code, signal, text } = await run(await wakeCli(), ['wrapped', ...process.argv.slice(2)]);
  const [, year, picture] = /^Saved your (\d+) to (.+\.png) \(/m.exec(text) ?? [];
  if (picture) {
    open(picture);
    console.log(`Saved ${path.basename(picture)}\n\nShare it: ${shareLink(year)}\nMade with Wake · ${SITE}`);
  } else {
    process.stdout.write(text);
  }
  process.exitCode = signal ? 128 + constants.signals[signal] : code;
} catch (e) {
  console.error(`${e instanceof Stop ? e.message : `Something went wrong: ${e.message}.`} See ${SITE}`);
  process.exitCode = 1;
}
