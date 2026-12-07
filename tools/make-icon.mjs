import zlib from 'node:zlib';
import fs from 'node:fs';
import path from 'node:path';

const OUT = path.resolve('assets');
fs.mkdirSync(OUT, { recursive: true });

function lerp(a, b, t) { return a + (b - a) * t; }

// 画一个圆角方块 + 白色下箭头，返回 RGBA（含 4x4 超采样抗锯齿）
function render(size) {
  const SS = 4;
  const W = size * SS;
  const buf = Buffer.alloc(size * size * 4);
  const r = size * 0.22 * SS;
  const top = [37, 99, 235];    // #2563EB
  const bot = [5, 150, 105];    // #059669

  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      let acc = [0, 0, 0, 0];
      for (let sy = 0; sy < SS; sy++) {
        for (let sx = 0; sx < SS; sx++) {
          const px = x * SS + sx + 0.5;
          const py = y * SS + sy + 0.5;
          // 圆角矩形内？
          const cx = Math.min(Math.max(px, r), W - r);
          const cy = Math.min(Math.max(py, r), W - r);
          const dx = px - cx, dy = py - cy;
          const inside = dx * dx + dy * dy <= r * r;
          if (!inside) continue;
          const t = py / W;
          let cr = lerp(top[0], bot[0], t);
          let cg = lerp(top[1], bot[1], t);
          let cb = lerp(top[2], bot[2], t);
          // 白色下箭头：竖杆 + 三角
          const ux = px / W, uy = py / W;
          const shaft = Math.abs(ux - 0.5) < 0.085 && uy > 0.20 && uy < 0.56;
          const tri = uy >= 0.54 && uy < 0.80 && Math.abs(ux - 0.5) < (0.80 - uy) * 0.95;
          if (shaft || tri) { cr = 255; cg = 255; cb = 255; }
          acc[0] += cr; acc[1] += cg; acc[2] += cb; acc[3] += 255;
        }
      }
      const i = (y * size + x) * 4;
      const n = SS * SS;
      if (acc[3] === 0) { buf[i] = 0; buf[i + 1] = 0; buf[i + 2] = 0; buf[i + 3] = 0; }
      else {
        buf[i] = Math.round(acc[0] / n);
        buf[i + 1] = Math.round(acc[1] / n);
        buf[i + 2] = Math.round(acc[2] / n);
        buf[i + 3] = Math.round(acc[3] / n);
      }
    }
  }
  return buf;
}

// --- PNG 编码 ---
const CRC_TABLE = (() => {
  const t = new Int32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c;
  }
  return t;
})();
function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}
function encodePNG(size, rgba) {
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y++) {
    raw[y * (size * 4 + 1)] = 0;
    rgba.copy(raw, y * (size * 4 + 1) + 1, y * size * 4, (y + 1) * size * 4);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(raw, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

// --- ICO（<=64 用 BMP，256 用 PNG） ---
function bmpEntry(size, rgba) {
  const hdr = Buffer.alloc(40);
  hdr.writeUInt32LE(40, 0);
  hdr.writeInt32LE(size, 4);
  hdr.writeInt32LE(size * 2, 8);
  hdr.writeUInt16LE(1, 12);
  hdr.writeUInt16LE(32, 14);
  hdr.writeUInt32LE(0, 16);
  hdr.writeUInt32LE(size * size * 4, 20);
  const pixels = Buffer.alloc(size * size * 4);
  for (let y = 0; y < size; y++) {
    const src = (size - 1 - y) * size * 4;
    for (let x = 0; x < size; x++) {
      const s = src + x * 4, d = (y * size + x) * 4;
      pixels[d] = rgba[s + 2]; pixels[d + 1] = rgba[s + 1]; pixels[d + 2] = rgba[s]; pixels[d + 3] = rgba[s + 3];
    }
  }
  const maskRow = Math.ceil(size / 32) * 4;
  const mask = Buffer.alloc(maskRow * size);
  return Buffer.concat([hdr, pixels, mask]);
}

const sizes = [256, 64, 48, 32, 16];
const rendered = new Map(sizes.map((s) => [s, render(s)]));

const entries = [];
for (const s of sizes) {
  const data = s >= 256 ? encodePNG(s, rendered.get(s)) : bmpEntry(s, rendered.get(s));
  entries.push({ size: s, data });
}
const header = Buffer.alloc(6);
header.writeUInt16LE(0, 0); header.writeUInt16LE(1, 2); header.writeUInt16LE(entries.length, 4);
let offset = 6 + entries.length * 16;
const dir = [];
for (const e of entries) {
  const b = Buffer.alloc(16);
  b[0] = e.size >= 256 ? 0 : e.size;
  b[1] = e.size >= 256 ? 0 : e.size;
  b[2] = 0; b[3] = 0;
  b.writeUInt16LE(1, 4);
  b.writeUInt16LE(32, 6);
  b.writeUInt32LE(e.data.length, 8);
  b.writeUInt32LE(offset, 12);
  offset += e.data.length;
  dir.push(b);
}
fs.writeFileSync(path.join(OUT, 'icon.ico'), Buffer.concat([header, ...dir, ...entries.map((e) => e.data)]));
fs.writeFileSync(path.join(OUT, 'logo-64.rgba'), rendered.get(64));
fs.writeFileSync(path.join(OUT, 'logo-256.png'), encodePNG(256, rendered.get(256)));
fs.writeFileSync(path.join(OUT, 'logo-32.png'), encodePNG(32, rendered.get(32)));
console.log('icon.ico', fs.statSync(path.join(OUT, 'icon.ico')).size);
console.log('logo-64.rgba', fs.statSync(path.join(OUT, 'logo-64.rgba')).size);
console.log('logo-256.png', fs.statSync(path.join(OUT, 'logo-256.png')).size);
