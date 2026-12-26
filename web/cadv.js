// Parser for the CADV v1 viewport payload (docs/PLAN.md 2.6), shared by the page and node --test.

const HEADER_BYTES = 48;
const STYLE_BYTES = 12;
const SEGMENT_BYTES = 20;
/** The status that `diffState` of a style stands for: see DiffStatus in src/render.rs. 0 is unchanged. */
const DIFF_STATUSES = [null, "added", "removed", "modified", "layer_changed"];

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
  const paperStyleStart = view.getUint32(40, true);
  const passCount = view.getUint32(44, true);

  let at = HEADER_BYTES;
  const styles = [];
  for (let i = 0; i < styleCnt; i++, at += STYLE_BYTES) {
    const rgba = view.getUint32(at, true);
    // The low four bits are the diff status; see STYLE_LITERAL_COLOR and STYLE_MASK in src/render.rs.
    const state = view.getUint8(at + 9);
    styles.push({
      r: rgba >>> 24,
      g: (rgba >>> 16) & 255,
      b: (rgba >>> 8) & 255,
      a: rgba & 255,
      widthPx: view.getFloat32(at + 4, true),
      dash: view.getUint8(at + 8),
      diffState: state & 0x0f,
      literalColor: Boolean(state & 0x40),
      isMask: Boolean(state & 0x80),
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

  // Where each pass after the first starts, when a wipeout splits the drawing into passes.
  let passes = null;
  if (passCount > 0) {
    passes = [];
    let lo = 0;
    for (let i = 0; i < passCount; i++) {
      const next = u32();
      if (next <= lo || next >= styleCnt) continue;
      passes.push([lo, next]);
      lo = next;
    }
    passes.push([lo, styleCnt]);
  }

  return {
    version, flags, plotStyled: Boolean(flags & 2), originX, originY, paperStyleStart, passes,
    styles, segCnt, segF32, segU32, fills, texts,
  };
}

/**
 * Draw a parsed CADV payload onto a 2D canvas context. When `paperStyleStart` splits Model Space
 * viewports/frames from direct Paper Space entities, each pass draws fills → segments → texts so
 * opaque Paper Space hatches sit cleanly on top of Model Space lines and texts. The `passes` of a
 * drawing with wipeouts are drawn the same way, so that each mask covers the passes before it:
 * a mask is filled with `maskColor`, the ground the drawing is on.
 *
 * `diffFilter`, when given, is the Set of the diff statuses to draw: what is unchanged is always drawn.
 */
export function drawCadv(ctx, cadv, {
  width, height, k, left, bottom, dpr, colors, dashes, font, capHeightEm, descender, linePitch,
  createPath = () => new Path2D(), diffFilter = null, maskColor,
}) {
  const split = cadv.paperStyleStart > 0 && cadv.paperStyleStart < cadv.styles.length
    ? cadv.paperStyleStart
    : 0;
  const passes = cadv.passes ?? (split ? [[0, split], [split, cadv.styles.length]] : [[0, cadv.styles.length]]);
  const { segF32: xy, segU32: ids } = cadv;
  let segAt = 0;
  const hidden = cadv.styles.map(({ diffState }) =>
    Boolean(diffFilter && DIFF_STATUSES[diffState] && !diffFilter.has(DIFF_STATUSES[diffState])));

  // What each pass fills and writes, sorted out in one scan of each: DRAWORDER makes hundreds of passes.
  let byPass = (items) => [items];
  if (passes.length > 1) {
    const passOf = new Int32Array(cadv.styles.length).fill(-1);
    passes.forEach(([lo, hi], p) => passOf.fill(p, lo, hi));
    byPass = (items) => {
      const buckets = passes.map(() => []);
      for (const item of items) buckets[passOf[item.styleId]]?.push(item);
      return buckets;
    };
  }
  const [fills, texts] = [byPass(cadv.fills), byPass(cadv.texts)];

  for (const [p, [lo, hi]] of passes.entries()) {
    for (const { styleId, loops } of fills[p]) {
      if (styleId < lo || styleId >= hi || hidden[styleId]) continue;
      const path = createPath();
      for (const loop of loops) {
        path.moveTo(left + loop[0] * k, bottom - loop[1] * k);
        for (let i = 2; i < loop.length; i += 2) path.lineTo(left + loop[i] * k, bottom - loop[i + 1] * k);
        path.closePath();
      }
      ctx.fillStyle = cadv.styles[styleId].isMask && maskColor ? maskColor : colors[styleId];
      ctx.fill(path, "evenodd");
    }

    ctx.lineJoin = "round";
    while (segAt < ids.length && ids[segAt + 4] < hi) {
      const id = ids[segAt + 4];
      if (hidden[id]) {
        // Segments are one run by style: the styles after a hidden one start where its run ends.
        while (segAt < ids.length && ids[segAt + 4] === id) segAt += 5;
        continue;
      }
      const style = cadv.styles[id];
      const dashed = style.dash > 0;
      ctx.strokeStyle = colors[id];
      ctx.lineWidth = style.widthPx * dpr;
      ctx.lineCap = dashed ? "butt" : "round";
      ctx.setLineDash(dashes[style.dash].map((d) => d * ctx.lineWidth));
      ctx.beginPath();
      let [endX, endY] = [NaN, NaN];
      for (; segAt < ids.length && ids[segAt + 4] === id; segAt += 5) {
        let x0 = left + xy[segAt] * k;
        let y0 = bottom - xy[segAt + 1] * k;
        let x1 = left + xy[segAt + 2] * k;
        let y1 = bottom - xy[segAt + 3] * k;
        if (dashed) {
          // Zoomed in, a grid line would otherwise cost millions of dashes off screen.
          const inside = clipSegment(x0, y0, x1, y1, width, height);
          if (!inside) continue;
          [x0, y0, x1, y1] = inside;
        }
        // Joined segments stay one line, which keeps dashes running along flattened curves.
        if (x0 !== endX || y0 !== endY) ctx.moveTo(x0, y0);
        ctx.lineTo(x1, y1);
        [endX, endY] = [x1, y1];
      }
      ctx.stroke();
    }

    for (const text of texts[p]) {
      if (text.styleId < lo || text.styleId >= hi || hidden[text.styleId]) continue;
      const size = text.height * k;
      const lines = text.text.split("\n");
      const below = (lines.length - 1) * linePitch;
      const first = [0, below + descender, (below - 1) / 2, -1][text.vAlign];
      const [cos, sin] = [Math.cos(text.rot), Math.sin(text.rot)];
      ctx.setTransform(cos, -sin, sin, cos, left + text.x * k, bottom - text.y * k);
      ctx.font = `${size / capHeightEm}px ${font}`;
      ctx.textAlign = ["left", "center", "right"][text.hAlign];
      ctx.fillStyle = colors[text.styleId];
      lines.forEach((line, i) => ctx.fillText(line, 0, (i * linePitch - first) * size));
    }
    ctx.setTransform(1, 0, 0, 1, 0, 0);
  }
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
