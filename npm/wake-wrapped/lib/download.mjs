import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, createWriteStream, readFileSync } from 'node:fs';
import https from 'node:https';
import { pipeline } from 'node:stream/promises';

export async function sha256(path) {
  const hash = createHash('sha256');
  await pipeline(createReadStream(path), hash);
  return hash.digest('hex');
}

/** The hash in a `.sha256` file from a release: one line, `<hash>  <file name>` */
export const hashIn = (path) => readFileSync(path, 'utf8').split(/\s/)[0];

/** Saves `url` to `path`, showing progress on stderr when a person is watching. */
export async function download(url, path) {
  const proxy = proxyFor(process.env);
  if (proxy) {
    const quiet = process.stderr.isTTY ? ['--progress-bar'] : ['--silent', '--show-error'];
    await curl([...quiet, '--fail', '--location', '--connect-timeout', '20', '--output', path, url], proxy);
    return;
  }
  const response = await get(url);
  const total = Number(response.headers['content-length']);
  let done = 0;
  const count = async function* (chunks) {
    for await (const chunk of chunks) {
      done += chunk.length;
      if (total) progress(`${Math.floor((done / total) * 100)}%`);
      yield chunk;
    }
  };
  progress('');
  try {
    await pipeline(response, count, createWriteStream(path));
  } finally {
    if (process.stderr.isTTY) process.stderr.write('\r\x1b[K');
  }
}

/** Resolves to the server's answer, whatever its status. Not fetch: in Node 24 it crashes the
 *  whole process when a server closes the connection while the file is still being written. */
function answer(url, ms = 30_000) {
  return new Promise((resolve, reject) => {
    const request = https.get(url, { timeout: ms }, resolve);
    request.on('timeout', () => request.destroy(new Error('the server stopped answering')));
    request.on('error', reject);
  });
}

/** The answer that is the file itself, after the redirects that lead to it */
async function get(url, redirects = 5) {
  const response = await answer(url);
  const { statusCode, headers } = response;
  if (statusCode === 200) return response;
  response.resume();
  if (statusCode > 300 && statusCode < 400 && headers.location && redirects > 0) {
    return get(new URL(headers.location, url), redirects - 1);
  }
  throw new Error(`the server answered ${statusCode}`);
}

/** Where `url` redirects to, without going there. Gives up when the server is silent for `ms`. */
export async function redirectOf(url, ms) {
  const proxy = proxyFor(process.env);
  if (proxy) {
    const head = await curl(['--silent', '--head', '--max-time', String(ms / 1000), url], proxy);
    const [, to] = /^location:\s*(\S+)/im.exec(head) ?? [];
    if (!to) throw new Error('the server did not say');
    return to;
  }
  const response = await answer(url, ms);
  response.resume();
  const { location } = response.headers;
  if (!location) throw new Error(`the server answered ${response.statusCode}`);
  return String(new URL(location, url));
}

function progress(text) {
  if (process.stderr.isTTY) process.stderr.write(`\r\x1b[KDownloading Wake's command line tool… ${text}`);
}

/** Node ignores proxy settings, npm and curl don't. */
function proxyFor(env) {
  const names = ['HTTPS_PROXY', 'https_proxy', 'ALL_PROXY', 'all_proxy', 'npm_config_https_proxy', 'npm_config_proxy'];
  return names.map((name) => env[name]).find((value) => value && value !== 'null');
}

/** Runs curl and resolves to what it printed. The proxy goes to it in its environment, not on
 *  its command line: it can carry a password, and other people on the same computer can read
 *  command lines. */
function curl(args, proxy) {
  return new Promise((resolve, reject) => {
    const env = { ...process.env, https_proxy: proxy };
    const child = spawn('curl', args, { env, stdio: ['ignore', 'pipe', 'inherit'] });
    const chunks = [];
    child.stdout.on('data', (chunk) => chunks.push(chunk));
    child.on('error', () => reject(new Error('curl, which is needed to go through your proxy, was not found')));
    child.on('close', (code) => {
      if (code === 0) resolve(Buffer.concat(chunks).toString());
      else reject(new Error(`curl stopped with code ${code}`));
    });
  });
}
