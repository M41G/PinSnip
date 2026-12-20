// Makes pinsnip.ico much smaller. Run after build-icon.ps1:  node assets/shrink-icon.js
// 1. Rounds the anti-aliased edge pixels to fewer shades (off by 8 of 255 at most, not visible).
//    The flat logo colours and fully clear or solid values are left exactly as they are.
// 2. Recompresses every PNG: Edge writes its screenshots with fast, loose compression; this
//    tries every PNG row filter and zlib setting and keeps the smallest result.
const fs = require('fs');
const path = require('path');
const zlib = require('zlib');

const BYTES_PER_PIXEL = 4; // icon PNGs are always 8-bit RGBA
const EDGE_STEP = 16; // edge pixel values are rounded to a multiple of this
const FLAT_COLORS = [[0x0a, 0x80, 0xf5], [0x33, 0x33, 0x33]]; // logo blue and the dark marks, kept exact
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const icoPath = path.join(__dirname, 'pinsnip.ico');

function paeth(left, up, upLeft) {
    const estimate = left + up - upLeft;
    const [dLeft, dUp, dUpLeft] = [Math.abs(estimate - left), Math.abs(estimate - up), Math.abs(estimate - upLeft)];
    return dLeft <= dUp && dLeft <= dUpLeft ? left : dUp <= dUpLeft ? up : upLeft;
}

/** What a filter type predicts for byte `i` of a row, from the bytes left of and above it. */
function predict(type, row, previous, i) {
    const left = i >= BYTES_PER_PIXEL ? row[i - BYTES_PER_PIXEL] : 0;
    const up = previous ? previous[i] : 0;
    const upLeft = previous && i >= BYTES_PER_PIXEL ? previous[i - BYTES_PER_PIXEL] : 0;
    return [0, left, up, (left + up) >> 1, paeth(left, up, upLeft)][type];
}

/** PNG file -> { width, height, rows: raw RGBA rows }. */
function decode(png) {
    if (!png.subarray(0, 8).equals(PNG_SIGNATURE)) throw new Error('icon entry is not a PNG');
    let header;
    const data = [];
    for (let at = 8; at < png.length; ) {
        const length = png.readUInt32BE(at);
        const type = png.toString('latin1', at + 4, at + 8);
        const body = png.subarray(at + 8, at + 8 + length);
        if (type === 'IHDR') header = body;
        if (type === 'IDAT') data.push(body);
        at += 12 + length;
    }
    const [width, height] = [header.readUInt32BE(0), header.readUInt32BE(4)];
    if (header[8] !== 8 || header[9] !== 6 || header[12] !== 0) throw new Error('expected 8-bit RGBA, not interlaced');
    const filtered = zlib.inflateSync(Buffer.concat(data));
    const stride = width * BYTES_PER_PIXEL;
    const rows = [];
    for (let y = 0; y < height; y++) {
        const type = filtered[y * (stride + 1)];
        const row = Buffer.from(filtered.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1)));
        for (let i = 0; i < stride; i++) row[i] = (row[i] + predict(type, row, rows[y - 1], i)) & 0xff;
        rows.push(row);
    }
    return { width, height, rows };
}

/** Rounds blended edge pixels to fewer shades, so they repeat more and compress better. */
function soften(rows) {
    for (const row of rows) {
        for (let x = 0; x < row.length; x += BYTES_PER_PIXEL) {
            if (row[x + 3] === 255 && FLAT_COLORS.some(color => color.every((value, channel) => row[x + channel] === value))) continue;
            for (let channel = 0; channel < BYTES_PER_PIXEL; channel++) {
                const value = row[x + channel];
                if (value !== 0 && value !== 255) row[x + channel] = Math.min(255, Math.round(value / EDGE_STEP) * EDGE_STEP);
            }
            if (row[x + 3] === 0) row.fill(0, x, x + 3); // colour under a clear pixel is never seen
        }
    }
}

function filterRow(type, row, previous) {
    const out = Buffer.alloc(row.length + 1);
    out[0] = type;
    for (let i = 0; i < row.length; i++) out[i + 1] = (row[i] - predict(type, row, previous, i)) & 0xff;
    return out;
}

/** Sum of the filtered bytes read as signed values: the usual guess at how well a row will compress. */
function weight(filtered) {
    let sum = 0;
    for (let i = 1; i < filtered.length; i++) sum += filtered[i] < 128 ? filtered[i] : 256 - filtered[i];
    return sum;
}

function chunk(type, body) {
    const out = Buffer.alloc(12 + body.length);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, 'latin1');
    body.copy(out, 8);
    out.writeUInt32BE(zlib.crc32(out.subarray(4, 8 + body.length)), 8 + body.length);
    return out;
}

/** Smallest PNG for the image over every fixed filter, the per-row guess, and every zlib strategy. */
function encode({ width, height, rows }) {
    const filterings = [0, 1, 2, 3, 4].map(type => rows.map((row, y) => filterRow(type, row, rows[y - 1])));
    filterings.push(rows.map((_, y) => filterings.slice(0, 5).map(rowsOfType => rowsOfType[y]).reduce((best, row) => (weight(row) < weight(best) ? row : best))));
    let smallest;
    for (const filtering of filterings) {
        for (const strategy of [zlib.constants.Z_DEFAULT_STRATEGY, zlib.constants.Z_FILTERED, zlib.constants.Z_RLE]) {
            const packed = zlib.deflateSync(Buffer.concat(filtering), { level: 9, memLevel: 9, strategy });
            if (!smallest || packed.length < smallest.length) smallest = packed;
        }
    }
    const header = Buffer.alloc(13);
    header.writeUInt32BE(width, 0);
    header.writeUInt32BE(height, 4);
    header.set([8, 6, 0, 0, 0], 8);
    return Buffer.concat([PNG_SIGNATURE, chunk('IHDR', header), chunk('IDAT', smallest), chunk('IEND', Buffer.alloc(0))]);
}

const ico = fs.readFileSync(icoPath);
const count = ico.readUInt16LE(4);
const directory = Buffer.from(ico.subarray(0, 6 + 16 * count));
const images = [];
let offset = directory.length;
for (let i = 0; i < count; i++) {
    const entry = 6 + 16 * i;
    const original = ico.subarray(ico.readUInt32LE(entry + 12), ico.readUInt32LE(entry + 12) + ico.readUInt32LE(entry + 8));
    const picture = decode(original);
    soften(picture.rows);
    const repacked = encode(picture);
    if (!Buffer.concat(decode(repacked).rows).equals(Buffer.concat(picture.rows))) throw new Error('PNG did not survive the round trip');
    const image = repacked.length < original.length ? repacked : original;
    console.log(`${picture.width} px: ${original.length} -> ${image.length} bytes`);
    directory.writeUInt32LE(image.length, entry + 8);
    directory.writeUInt32LE(offset, entry + 12);
    offset += image.length;
    images.push(image);
}
fs.writeFileSync(icoPath, Buffer.concat([directory, ...images]));
console.log(`pinsnip.ico: ${ico.length} -> ${offset} bytes`);
