// Generates the Drivyn app icons (PNG + ICO) without any external dependencies.
// Usage: node scripts/gen-icons.mjs
import { deflateSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "src-tauri", "icons");
mkdirSync(outDir, { recursive: true });

const crcTable = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([len, body, crc]);
}

function encodePng(size, rgba) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y++) {
    raw[y * (size * 4 + 1)] = 0;
    rgba.copy(raw, y * (size * 4 + 1) + 1, y * size * 4, (y + 1) * size * 4);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function roundedRectSdf(x, y, cx, cy, halfW, halfH, r) {
  const dx = Math.abs(x - cx) - (halfW - r);
  const dy = Math.abs(y - cy) - (halfH - r);
  const outside = Math.hypot(Math.max(dx, 0), Math.max(dy, 0));
  return outside + Math.min(Math.max(dx, dy), 0) - r;
}

function roundedBarSdf(x, y, cx, cy, halfW, halfH, r) {
  return roundedRectSdf(x, y, cx, cy, halfW, halfH, r);
}

// Glyph: a downward arrow above a tray (an update symbol). Coordinates are normalized 0..1.
function glyphSdf(x, y) {
  const shaft = roundedBarSdf(x, y, 0.5, 0.36, 0.075, 0.17, 0.05);
  // Arrow head: isosceles triangle pointing down, centered at x=0.5.
  const tipY = 0.665;
  const baseY = 0.47;
  const half = 0.235;
  const t = Math.min(Math.max((y - baseY) / (tipY - baseY), 0), 1);
  const halfAtY = half * (1 - t);
  const triangle = y >= baseY && y <= tipY ? Math.abs(x - 0.5) - halfAtY : 1;
  const head = triangle;
  const tray = roundedBarSdf(x, y, 0.5, 0.8, 0.3, 0.055, 0.05);
  return Math.min(shaft, head, tray);
}

function renderIcon(size) {
  const rgba = Buffer.alloc(size * size * 4);
  const samples = size >= 48 ? 4 : 6;
  const margin = 0.045;
  const half = 0.5 - margin;
  const radius = 0.21;
  for (let py = 0; py < size; py++) {
    for (let px = 0; px < size; px++) {
      let bgCoverage = 0;
      let fgCoverage = 0;
      let gradSum = 0;
      for (let sy = 0; sy < samples; sy++) {
        for (let sx = 0; sx < samples; sx++) {
          const x = (px + (sx + 0.5) / samples) / size;
          const y = (py + (sy + 0.5) / samples) / size;
          const bg = roundedRectSdf(x, y, 0.5, 0.5, half, half, radius);
          if (bg <= 0) {
            bgCoverage++;
            gradSum += (x + y) / 2;
            const fg = glyphSdf(x, y);
            if (fg <= 0.004) fgCoverage++;
          }
        }
      }
      const total = samples * samples;
      const a = bgCoverage / total;
      const i = (py * size + px) * 4;
      if (a === 0) continue;
      const g = bgCoverage ? gradSum / bgCoverage : 0.5;
      // Gradient #2563eb -> #0ea5e9
      const bgR = 37 + (14 - 37) * g;
      const bgG = 99 + (165 - 99) * g;
      const bgB = 235 + (233 - 235) * g;
      const f = fgCoverage / total;
      const fgR = 255;
      const fgG = 255;
      const fgB = 255;
      const fgAlpha = 0.96;
      const r = bgR * (1 - f) + fgR * f * fgAlpha + bgR * f * (1 - fgAlpha);
      const gg = bgG * (1 - f) + fgG * f * fgAlpha + bgG * f * (1 - fgAlpha);
      const b = bgB * (1 - f) + fgB * f * fgAlpha + bgB * f * (1 - fgAlpha);
      rgba[i] = Math.round(r);
      rgba[i + 1] = Math.round(gg);
      rgba[i + 2] = Math.round(b);
      rgba[i + 3] = Math.round(a * 255);
    }
  }
  return encodePng(size, rgba);
}

function encodeIco(images) {
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(images.length, 4);
  const entries = [];
  let offset = 6 + images.length * 16;
  for (const { size, png } of images) {
    const e = Buffer.alloc(16);
    e[0] = size >= 256 ? 0 : size;
    e[1] = size >= 256 ? 0 : size;
    e[2] = 0;
    e[3] = 0;
    e.writeUInt16LE(1, 4);
    e.writeUInt16LE(32, 6);
    e.writeUInt32LE(png.length, 8);
    e.writeUInt32LE(offset, 12);
    entries.push(e);
    offset += png.length;
  }
  return Buffer.concat([header, ...entries, ...images.map((i) => i.png)]);
}

const png32 = renderIcon(32);
const png48 = renderIcon(48);
const png128 = renderIcon(128);
const png256 = renderIcon(256);

writeFileSync(join(outDir, "32x32.png"), png32);
writeFileSync(join(outDir, "128x128.png"), png128);
writeFileSync(join(outDir, "128x128@2x.png"), png256);
writeFileSync(join(outDir, "icon.png"), png256);
writeFileSync(
  join(outDir, "icon.ico"),
  encodeIco([
    { size: 32, png: png32 },
    { size: 48, png: png48 },
    { size: 256, png: png256 },
  ]),
);
console.log(`Icons written to ${outDir}`);
