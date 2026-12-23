#!/usr/bin/env node
// Runs `wake-cli wrapped` on a computer that may not have Wake: downloads the wake-cli of
// this package's version once, checks it against the hash shipped in this package, runs it
// with the arguments given here, and opens the picture. That download is the only request.
import { spawn } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync } from 'node:fs';
import { constants, homedir } from 'node:os';
import path from 'node:path';
import { buildFor, downloadUrl, version } from '../lib/builds.mjs';
import { download, sha256 } from '../lib/download.mjs';

const { env, platform } = process;
const SITE = 'https://wake.cool';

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

/** The hash this package was published with. Reading it from the release instead would
 *  accept whatever replaced the file there. */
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

let partial; // where the download goes until it is checked
process.on('exit', () => partial && rmSync(partial, { force: true }));

async function wakeCli() {
  if (env.WAKE_WRAPPED_CLI) return env.WAKE_WRAPPED_CLI; // a local build, for testing
  const name = buildFor(platform, process.arch);
  if (!name) throw new Stop(`Wake has no build for ${platform} on ${process.arch} yet.`);
  const expected = publishedHash(name);
  const file = path.join(cacheDir(), name);
  if (existsSync(file) && (await sha256(file)) === expected) return file;

  mkdirSync(path.dirname(file), { recursive: true });
  partial = `${file}.${process.pid}.part`;
  await download(downloadUrl(name), partial).catch((e) => {
    throw new Stop(`Could not download Wake's command line tool: ${e.message}.`);
  });
  if ((await sha256(partial)) !== expected) {
    throw new Stop('The downloaded file does not match its checksum, so it was deleted without running it.');
  }
  chmodSync(partial, 0o755);
  renameSync(partial, file);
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
