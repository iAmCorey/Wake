// Runs before `npm pack` and `npm publish`. Downloads every wake-cli of this version's
// release and writes their hashes into the package, so that a file changed on the release
// afterwards no longer runs. Fails while the release is incomplete.
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { allBuilds, downloadUrl, version } from '../lib/builds.mjs';
import { download, sha256 } from '../lib/download.mjs';

const here = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const repo = path.join(here, '..', '..');
const checksums = path.join(here, 'checksums.json');
rmSync(checksums, { force: true });

async function hashes(temp) {
  const files = {};
  for (const name of allBuilds) {
    const file = path.join(temp, name);
    for (const suffix of ['', '.sha256']) {
      const url = downloadUrl(name + suffix);
      await download(url, file + suffix).catch((e) => {
        throw new Error(`${url}: ${e.message}`);
      });
    }
    files[name] = await sha256(file);
    // The release's own hash was taken before the upload: the two differ when the upload broke
    if (readFileSync(`${file}.sha256`, 'utf8').split(/\s/)[0] !== files[name]) {
      throw new Error(`${name} does not match its .sha256 on the release`);
    }
    console.error(`${files[name]}  ${name}`);
  }
  return files;
}

const temp = mkdtempSync(path.join(tmpdir(), 'npm-wake-wrapped-'));
try {
  const files = await hashes(temp);
  writeFileSync(checksums, `${JSON.stringify({ version, files }, null, 2)}\n`);
  copyFileSync(path.join(repo, 'LICENSE'), path.join(here, 'LICENSE'));
  // The font wake-cli draws with is under the SIL Open Font License, whose text has to come along
  copyFileSync(path.join(repo, 'crates/wake-core/assets/fonts/OFL.txt'), path.join(here, 'OFL.txt'));
} catch (e) {
  console.error(`Can't pack wake-wrapped ${version}: ${e.message}`);
  process.exitCode = 1;
} finally {
  rmSync(temp, { recursive: true, force: true });
}
