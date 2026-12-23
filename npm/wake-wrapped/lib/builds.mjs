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

const fileName = (build) => `wake-cli-${version}-${build}`;

export const allBuilds = [...new Set(Object.values(BUILDS))].map(fileName);

/** The file for this computer, or undefined when there is none */
export function buildFor(platform, arch) {
  const build = BUILDS[`${platform}-${arch}`];
  return build && fileName(build);
}

export const downloadUrl = (name) => `https://github.com/iAmCorey/Wake/releases/download/v${version}/${name}`;
