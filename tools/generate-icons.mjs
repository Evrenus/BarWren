// Regenerates app/icons from the SVG sources in app/icons/src. Run in this folder: npm run icons
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Resvg } from "@resvg/resvg-js";

const icons = new URL("../app/icons/", import.meta.url);

/** Small sizes have their own drawing, all other sizes use the full one. */
const ownDrawing = new Set([16, 20, 24]);
const sourceFor = (size) => (ownDrawing.has(size) ? `barwren-${size}` : "barwren");

function render(name, size) {
  const svg = readFileSync(new URL(`src/${name}.svg`, icons), "utf8");
  return new Resvg(svg, { fitTo: { mode: "width", value: size } }).render();
}

/** A 32-bit BMP icon image. Windows tools read it at every size, which is not true for PNG. */
function toDib({ width, height, pixels }) {
  const header = Buffer.alloc(40);
  header.writeUInt32LE(40, 0);
  header.writeInt32LE(width, 4);
  header.writeInt32LE(height * 2, 8);
  header.writeUInt16LE(1, 12);
  header.writeUInt16LE(32, 14);

  const colour = Buffer.alloc(width * height * 4);
  const maskStride = Math.ceil(width / 32) * 4;
  const mask = Buffer.alloc(maskStride * height);
  for (let y = 0; y < height; y++) {
    const row = height - 1 - y;
    for (let x = 0; x < width; x++) {
      const from = (y * width + x) * 4;
      const to = (row * width + x) * 4;
      const alpha = pixels[from + 3];
      // resvg gives premultiplied RGBA, the icon needs straight BGRA.
      const straight = (channel) =>
        alpha === 0 ? 0 : Math.min(255, Math.round((pixels[from + channel] * 255) / alpha));
      colour[to] = straight(2);
      colour[to + 1] = straight(1);
      colour[to + 2] = straight(0);
      colour[to + 3] = alpha;
      if (alpha === 0) mask[row * maskStride + (x >> 3)] |= 0x80 >> (x & 7);
    }
  }
  return Buffer.concat([header, colour, mask]);
}

function createIco(sizes) {
  const images = sizes.map((size) => {
    const image = render(sourceFor(size), size);
    return size >= 256 ? image.asPng() : toDib(image);
  });
  const directory = Buffer.alloc(6 + 16 * sizes.length);
  directory.writeUInt16LE(1, 2);
  directory.writeUInt16LE(sizes.length, 4);
  let offset = directory.length;
  images.forEach((image, i) => {
    const entry = 6 + 16 * i;
    directory.writeUInt8(sizes[i] % 256, entry);
    directory.writeUInt8(sizes[i] % 256, entry + 1);
    directory.writeUInt16LE(1, entry + 4);
    directory.writeUInt16LE(32, entry + 6);
    directory.writeUInt32LE(image.length, entry + 8);
    directory.writeUInt32LE(offset, entry + 12);
    offset += image.length;
  });
  return Buffer.concat([directory, ...images]);
}

const files = {
  "icon.ico": createIco([16, 20, 24, 32, 48, 64, 256]),
  "icon.png": render("barwren", 512).asPng(),
  "32x32.png": render("barwren", 32).asPng(),
  "128x128.png": render("barwren", 128).asPng(),
  "128x128@2x.png": render("barwren", 256).asPng(),
  "tray-light.png": render("tray-light", 32).asPng(),
  "tray-dark.png": render("tray-dark", 32).asPng(),
};
for (const [name, data] of Object.entries(files)) {
  writeFileSync(new URL(name, icons), data);
  console.log(`${fileURLToPath(new URL(name, icons))} (${data.length} bytes)`);
}
