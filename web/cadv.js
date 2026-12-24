// Parser for the CADV v1 viewport payload (docs/PLAN.md 2.6), shared by the page and node --test.

const HEADER_BYTES = 48;
const STYLE_BYTES = 12;
const SEGMENT_BYTES = 20;

/**
 * Coordinates are relative to (originX, originY), Y up, in drawing units.
 *
 * Segments stay in the response buffer: segment i is segF32[5i .. 5i+3] = x0, y0, x1, y1 and
 * segU32[5i+4] = its style index. They are sorted by style.
 */
export function parseCadv(buffer) {
  const view = new DataView(buffer);
  const magic = String.fromCharCode(...new Uint8Array(buffer, 0, 4));
  const version = view.getUint16(4, true);
  if (magic !== "CADV" || version !== 1) {
    throw new Error(`not a CADV v1 payload (${magic} v${version})`);
  }
  const flags = view.getUint16(6, true);
  const originX = view.getFloat64(8, true);
  const originY = view.getFloat64(16, true);
  const styleCnt = view.getUint32(24, true);
  const segCnt = view.getUint32(28, true);
  const fillCnt = view.getUint32(32, true);
  const textCnt = view.getUint32(36, true);

  let at = HEADER_BYTES;
  const styles = [];
  for (let i = 0; i < styleCnt; i++, at += STYLE_BYTES) {
    const rgba = view.getUint32(at, true);
    styles.push({
      r: rgba >>> 24,
      g: (rgba >>> 16) & 255,
      b: (rgba >>> 8) & 255,
      a: rgba & 255,
      widthPx: view.getFloat32(at + 4, true),
      dash: view.getUint8(at + 8),
      diffState: view.getUint8(at + 9),
      layerId: view.getUint16(at + 10, true),
    });
  }

  const segF32 = new Float32Array(buffer, at, segCnt * 5);
  const segU32 = new Uint32Array(buffer, at, segCnt * 5);
  at += segCnt * SEGMENT_BYTES;

  const u32 = () => {
    at += 4;
    return view.getUint32(at - 4, true);
  };
  const f32 = () => {
    at += 4;
    return view.getFloat32(at - 4, true);
  };

  const fills = [];
  for (let i = 0; i < fillCnt; i++) {
    const styleId = u32();
    const loops = [];
    for (let left = u32(); left > 0; left--) {
      const loop = new Float32Array(u32() * 2);
      for (let k = 0; k < loop.length; k++) loop[k] = f32();
      loops.push(loop);
    }
    fills.push({ styleId, loops });
  }

  // Text records are unpadded, so they can start at any byte offset.
  const utf8 = new TextDecoder("utf-8");
  const texts = [];
  for (let i = 0; i < textCnt; i++) {
    const [x, y, height, rot] = [f32(), f32(), f32(), f32()];
    const styleId = u32();
    const align = view.getUint8(at);
    at += 4;
    const byteLen = u32();
    const text = utf8.decode(new Uint8Array(buffer, at, byteLen));
    at += byteLen;
    texts.push({ x, y, height, rot, styleId, hAlign: align & 15, vAlign: align >> 4, text });
  }

  return { version, flags, originX, originY, styles, segCnt, segF32, segU32, fills, texts };
}

/** Part of a segment inside the rectangle (0, 0)-(w, h) as [x0, y0, x1, y1], or null. */
export function clipSegment(x0, y0, x1, y1, w, h) {
  const dx = x1 - x0;
  const dy = y1 - y0;
  let from = 0;
  let to = 1;
  for (const [d, lo, hi] of [[dx, -x0, w - x0], [dy, -y0, h - y0]]) {
    if (d === 0) {
      if (lo > 0 || hi < 0) return null;
    } else {
      from = Math.max(from, Math.min(lo / d, hi / d));
      to = Math.min(to, Math.max(lo / d, hi / d));
    }
  }
  if (from > to) return null;
  return [x0 + from * dx, y0 + from * dy, x0 + to * dx, y0 + to * dy];
}
