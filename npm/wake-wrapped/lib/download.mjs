import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, createWriteStream } from 'node:fs';
import https from 'node:https';
import { pipeline } from 'node:stream/promises';

export async function sha256(path) {
  const hash = createHash('sha256');
  await pipeline(createReadStream(path), hash);
  return hash.digest('hex');
}

/** Saves `url` to `path`, showing progress on stderr when a person is watching. */
export async function download(url, path) {
  const proxy = proxyFor(process.env);
  if (proxy) return curl(url, path, proxy);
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

/** Not fetch: in Node 24 it crashes the whole process when a server closes the connection
 *  while the file is still being written. */
function get(url, redirects = 5) {
  return new Promise((resolve, reject) => {
    const request = https.get(url, { timeout: 30_000 }, (response) => {
      const { statusCode, headers } = response;
      if (statusCode === 200) return resolve(response);
      response.resume();
      if (statusCode > 300 && statusCode < 400 && headers.location && redirects > 0) {
        resolve(get(new URL(headers.location, url), redirects - 1));
      } else {
        reject(new Error(`the server answered ${statusCode}`));
      }
    });
    request.on('timeout', () => request.destroy(new Error('the server stopped answering')));
    request.on('error', reject);
  });
}

function progress(text) {
  if (process.stderr.isTTY) process.stderr.write(`\r\x1b[KDownloading Wake's command line tool… ${text}`);
}

/** Node ignores proxy settings, npm and curl don't. */
function proxyFor(env) {
  const names = ['HTTPS_PROXY', 'https_proxy', 'ALL_PROXY', 'all_proxy', 'npm_config_https_proxy', 'npm_config_proxy'];
  return names.map((name) => env[name]).find((value) => value && value !== 'null');
}

/** The proxy goes to curl in its environment, not on its command line: it can carry a
 *  password, and other people on the same computer can read command lines. */
function curl(url, path, proxy) {
  const quiet = process.stderr.isTTY ? ['--progress-bar'] : ['--silent', '--show-error'];
  const args = [...quiet, '--fail', '--location', '--connect-timeout', '20', '--output', path, url];
  return new Promise((resolve, reject) => {
    const env = { ...process.env, https_proxy: proxy };
    const child = spawn('curl', args, { env, stdio: ['ignore', 'ignore', 'inherit'] });
    child.on('error', () => reject(new Error('curl, which is needed to go through your proxy, was not found')));
    child.on('close', (code) => (code === 0 ? resolve() : reject(new Error(`curl stopped with code ${code}`))));
  });
}
