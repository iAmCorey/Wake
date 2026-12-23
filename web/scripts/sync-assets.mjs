// Copies the brand marks (crates/wake-core/assets/brands) and the app icon
// (crates/wake/assets/icon.svg) into public/, resized for the web. The app is the
// single source: nothing here is checked in.
import { mkdir, readdir, copyFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import sharp from 'sharp';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const assets = path.resolve(root, '../crates/wake/assets');
const brandDir = path.resolve(root, '../crates/wake-core/assets/brands');
const pub = path.join(root, 'public');

await mkdir(path.join(pub, 'brands'), { recursive: true });

const brands = (await readdir(brandDir)).filter((f) => f.endsWith('.png'));
await Promise.all(
  brands.map((file) =>
    sharp(path.join(brandDir, file))
      .resize(96, 96, { fit: 'contain', background: { r: 0, g: 0, b: 0, alpha: 0 } })
      .webp({ quality: 90 })
      .toFile(path.join(pub, 'brands', file.replace(/\.png$/, '.webp'))),
  ),
);

const svg = path.join(assets, 'icon.svg');
await copyFile(svg, path.join(pub, 'favicon.svg'));
// 32: PNG favicon fallback; 180: apple-touch-icon; 192 / 512: web manifest.
for (const size of [32, 180, 192, 512]) {
  await sharp(svg, { density: 300 }).resize(size, size).png().toFile(path.join(pub, `icon-${size}.png`));
}

console.log(`sync-assets: ${brands.length} brand marks, app icon`);
