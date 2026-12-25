// The standalone wake-cli builds on each GitHub release. The names are set in
// .github/workflows/release.yml.
import { readFileSync } from 'node:fs';

export const { version } = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));

const MAC = 'macos-universal';
const WINDOWS = 'windows-x86_64.exe';

/** Node's `${platform}-${arch}` → the build that runs there */
const BUILDS = {
  'darwin-arm64': MAC,
  'darwin-x64': MAC,
  'linux-arm64': 'linux-arm64',
  'linux-x64': 'linux-amd64',
  'win32-x64': WINDOWS,
  'win32-arm64': WINDOWS, // Windows on ARM runs x64 programs
};

const fileName = (build, v) => `wake-cli-${v}-${build}`;

/** The release a name written by `fileName` belongs to, like 0.12.3. Undefined for other names. */
export const versionOf = (name) => /^wake-cli-(\d+\.\d+\.\d+)-/.exec(name)?.[1];

/** Every build of the release this package was published with */
export const allBuilds = [...new Set(Object.values(BUILDS))].map((build) => fileName(build, version));

/** The file of release `v` for this computer, or undefined when there is none */
export function buildFor(platform, arch, v = version) {
  const build = BUILDS[`${platform}-${arch}`];
  return build && fileName(build, v);
}

const RELEASES = 'https://github.com/iAmCorey/Wake/releases';

/** Answers with a redirect to the page of the newest release */
export const LATEST = `${RELEASES}/latest`;

/** The release such a page is about, like 0.12.3. Undefined unless its tag is a plain version. */
export const releaseOf = (page) => /\/releases\/tag\/v(\d+\.\d+\.\d+)$/.exec(page)?.[1];

/** Where a release keeps `name`, a build or the `.sha256` next to it */
export const downloadUrl = (name) => `${RELEASES}/download/v${versionOf(name)}/${name}`;

/** Whether release `a` came after release `b`, both written like 0.12.3 */
export function isNewer(a, b) {
  const [x, y] = [a, b].map((v) => v.split('.').map(Number));
  const at = x.findIndex((n, i) => n !== y[i]);
  return at >= 0 && x[at] > y[at];
}
