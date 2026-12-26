// The 3D model the page shows, and the STL reader that makes one.

/**
 * The model of the parts of a 3D file. A part comes in as `{ name, color, positions, normals, indices }`:
 * `positions` are x, y, z in file coordinates (f64), `normals` per vertex or absent, `color` RGB in 0..1 or null.
 *
 * Returns `{ origin, bbox, parts, stats }`. `bbox` (`min_x` .. `max_z`) is in file coordinates and `origin` is its
 * centre. Positions leave as Float32Array relative to `origin`, which is subtracted in f64 first, so a
 * model far from zero keeps its shape. Area and volume are measured in f64 the same way.
 *
 * A part has a `volume` when every shell of it is closed, and `null` otherwise. Shells add up whichever
 * way they are wound, and a shell inside another is a cavity that is taken away.
 *
 * step-worker.js is a classic Worker and cannot import, so it holds a copy of this function, which
 * step-worker.test.mjs compares with this one.
 */
export function computeMeshMetrics(rawParts) {
  const lo = [Infinity, Infinity, Infinity];
  const hi = [-Infinity, -Infinity, -Infinity];
  for (const { positions } of rawParts) {
    for (let i = 0; i < positions.length; i++) {
      if (positions[i] < lo[i % 3]) lo[i % 3] = positions[i];
      if (positions[i] > hi[i % 3]) hi[i % 3] = positions[i];
    }
  }
  const origin = lo.map((v, k) => (v + hi[k]) / 2);
  const bboxOf = (min, max) => ({ min_x: min[0], min_y: min[1], min_z: min[2], max_x: max[0], max_y: max[1], max_z: max[2] });
  // Vertices within a millionth of the model's diagonal of each other are one vertex.
  const grid = Math.hypot(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]) * 1e-6 || 1;
  const stats = { parts: rawParts.length, triangles: 0, vertices: 0, area: 0, volume: 0, isWatertight: true };

  const parts = rawParts.map((raw, index) => {
    const count = raw.positions.length / 3;
    const indices = Uint32Array.from(raw.indices);
    const triangles = indices.length / 3;
    const local = new Float64Array(count * 3);
    const partLo = [Infinity, Infinity, Infinity];
    const partHi = [-Infinity, -Infinity, -Infinity];
    const weld = new Int32Array(count);
    const seen = new Map();
    const at = []; // x, y, z of each welded vertex
    for (let i = 0; i < count * 3; i += 3) {
      for (let k = 0; k < 3; k++) {
        local[i + k] = raw.positions[i + k] - origin[k];
        partLo[k] = Math.min(partLo[k], raw.positions[i + k]);
        partHi[k] = Math.max(partHi[k], raw.positions[i + k]);
      }
      const key = Math.round(local[i] / grid) + "," + Math.round(local[i + 1] / grid) + "," + Math.round(local[i + 2] / grid);
      let id = seen.get(key);
      if (id === undefined) {
        id = seen.size;
        seen.set(key, id);
        at.push(local[i], local[i + 1], local[i + 2]);
      }
      weld[i / 3] = id;
    }

    const sums = new Float64Array(count * 3); // area-weighted face normals at each vertex
    const half = new Map(); // directed edge between welded vertices -> its triangle
    const solid = []; // triangles whose three welded vertices differ
    let area = 0;
    let closed = true;
    for (let t = 0; t < indices.length; t += 3) {
      const a = indices[t] * 3, b = indices[t + 1] * 3, c = indices[t + 2] * 3;
      const ux = local[b] - local[a], uy = local[b + 1] - local[a + 1], uz = local[b + 2] - local[a + 2];
      const vx = local[c] - local[a], vy = local[c + 1] - local[a + 1], vz = local[c + 2] - local[a + 2];
      const nx = uy * vz - uz * vy, ny = uz * vx - ux * vz, nz = ux * vy - uy * vx;
      const triArea = Math.hypot(nx, ny, nz) / 2;
      area += triArea;
      for (const v of [a, b, c]) {
        sums[v] += nx;
        sums[v + 1] += ny;
        sums[v + 2] += nz;
      }
      const w = [weld[a / 3], weld[b / 3], weld[c / 3]];
      if (w[0] === w[1] || w[1] === w[2] || w[2] === w[0]) {
        if (triArea > 0) closed = false;
        continue;
      }
      solid.push(t);
      for (let e = 0; e < 3; e++) {
        const key = w[e] * seen.size + w[(e + 1) % 3];
        if (half.has(key)) closed = false;
        half.set(key, t);
      }
    }
    const normals = new Float32Array(count * 3);
    for (let i = 0; i < count * 3; i += 3) {
      let from = raw.normals ?? sums;
      let length = Math.hypot(from[i], from[i + 1], from[i + 2]);
      if (!(length > 0)) {
        from = sums;
        length = Math.hypot(from[i], from[i + 1], from[i + 2]);
      }
      if (length > 0) for (let k = 0; k < 3; k++) normals[i + k] = from[i + k] / length;
    }

    // A volume needs every shell closed: each directed edge once, and its reverse once.
    const shellOf = Int32Array.from(indices, (_, i) => i);
    const find = (t) => {
      while (shellOf[t] !== t) t = shellOf[t] = shellOf[shellOf[t]];
      return t;
    };
    closed &&= half.size > 0;
    for (const [key, t] of closed ? half : []) {
      const twin = half.get((key % seen.size) * seen.size + Math.floor(key / seen.size));
      if (twin === undefined) {
        closed = false;
        break;
      }
      shellOf[find(t)] = find(twin);
    }
    let volume = null;
    if (closed) {
      const corner = (t, e) => weld[indices[t + e]] * 3;
      const shells = new Map();
      for (const t of solid) {
        const root = find(t);
        if (!shells.has(root)) shells.set(root, { tris: [], six: 0, lo: [Infinity, Infinity, Infinity], hi: [-Infinity, -Infinity, -Infinity] });
        const shell = shells.get(root);
        const a = corner(t, 0), b = corner(t, 1), c = corner(t, 2);
        shell.tris.push(t);
        shell.six += at[a] * (at[b + 1] * at[c + 2] - at[b + 2] * at[c + 1])
          + at[a + 1] * (at[b + 2] * at[c] - at[b] * at[c + 2])
          + at[a + 2] * (at[b] * at[c + 1] - at[b + 1] * at[c]);
        for (const v of [a, b, c]) {
          for (let k = 0; k < 3; k++) {
            shell.lo[k] = Math.min(shell.lo[k], at[v + k]);
            shell.hi[k] = Math.max(shell.hi[k], at[v + k]);
          }
        }
      }
      // Whether the +X ray from p crosses the shell an odd number of times: p is inside it.
      const encloses = (shell, px, py, pz) => {
        // Which side of a->b the point is on, seen along X. A point on the edge is placed as
        // p + (e, e*e) would be, and both triangles of the edge agree, so the ray crosses the edge once.
        const side = (ay, az, by, bz) => (ay > by || (ay === by && az > bz)
          ? -side(by, bz, ay, az)
          : (by - ay) * (pz - az) - (bz - az) * (py - ay) || az - bz || by - ay);
        let crossings = 0;
        for (const t of shell.tris) {
          const a = corner(t, 0), b = corner(t, 1), c = corner(t, 2);
          const s0 = side(at[a + 1], at[a + 2], at[b + 1], at[b + 2]);
          const s1 = side(at[b + 1], at[b + 2], at[c + 1], at[c + 2]);
          const s2 = side(at[c + 1], at[c + 2], at[a + 1], at[a + 2]);
          if (!(s0 > 0 && s1 > 0 && s2 > 0) && !(s0 < 0 && s1 < 0 && s2 < 0)) continue;
          const ux = at[b] - at[a], uy = at[b + 1] - at[a + 1], uz = at[b + 2] - at[a + 2];
          const vx = at[c] - at[a], vy = at[c + 1] - at[a + 1], vz = at[c + 2] - at[a + 2];
          const nx = uy * vz - uz * vy, ny = uz * vx - ux * vz, nz = ux * vy - uy * vx;
          if (nx !== 0 && at[a] - (ny * (py - at[a + 1]) + nz * (pz - at[a + 2])) / nx > px) crossings++;
        }
        return crossings % 2 === 1;
      };
      // A shell inside an odd number of others is a cavity, whichever way it is wound.
      volume = 0;
      for (const shell of shells.values()) {
        const p = corner(shell.tris[0], 0);
        let depth = 0;
        for (const other of shells.values()) {
          const within = [0, 1, 2].every((k) => at[p + k] >= other.lo[k] && at[p + k] <= other.hi[k]);
          if (other !== shell && within && encloses(other, at[p], at[p + 1], at[p + 2])) depth++;
        }
        volume += (depth % 2 ? -1 : 1) * Math.abs(shell.six) / 6;
      }
    }

    stats.triangles += triangles;
    stats.vertices += seen.size;
    stats.area += area;
    if (volume === null) stats.isWatertight = false;
    else stats.volume += volume;
    return {
      id: "p" + index, name: raw.name, color: raw.color ?? null,
      positions: new Float32Array(local), normals, indices,
      bbox: bboxOf(partLo, partHi), triangles, area, volume,
    };
  });
  if (!stats.isWatertight) stats.volume = null;
  return { origin, bbox: bboxOf(lo, hi), parts, stats };
}

/** `#RRGGBB` as RGB in 0..1, and null for anything else. */
const hexColor = (color) => (/^#[0-9a-f]{6}$/i.test(color ?? "") ? [1, 3, 5].map((k) => parseInt(color.slice(k, k + 2), 16) / 255) : null);

/**
 * Read a binary or ASCII STL. STL has no unit: millimetres are assumed unless the 80-byte header of a binary file
 * says `; unit=mm|cm|m|in|ft`, as the files written by cad-gen.js and `cad_create_3d` do.
 *
 * The parts are, in this order: those of `meta` (`{ unit, parts: [[name, "#RRGGBB" | null, triangles], ...] }`, what
 * `cad serve` knows of a model its agent made) when their triangles add up to the file's; else the runs of triangles
 * of one VisCAM colour (bit 15 of the attribute word set, then 5 bits each of R, G and B), a word without that bit being
 * no colour whatever its other bits; else one part without a colour. A Materialise header (`COLOR=`) packs its colours
 * another way and is read as having none.
 */
export function parseStl(bytes, fileName, meta = null) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let positions;
  let normals;
  let attrs = null;
  let headerUnit = null;
  // By size first: the 80-byte header of a binary STL may begin with "solid" too.
  if (bytes.byteLength >= 84 && 84 + view.getUint32(80, true) * 50 === bytes.byteLength) {
    const triangles = view.getUint32(80, true);
    const header = String.fromCharCode(...bytes.subarray(0, 80));
    headerUnit = header.match(/;\s*unit=(mm|cm|m|in|ft)\b/i)?.[1].toLowerCase() ?? null;
    if (!/\bCOLOR=/i.test(header)) attrs = new Uint16Array(triangles);
    positions = new Float64Array(triangles * 9);
    normals = new Float64Array(triangles * 9);
    for (let t = 0; t < triangles; t++) {
      for (let k = 0; k < 9; k++) {
        positions[t * 9 + k] = view.getFloat32(84 + t * 50 + 12 + k * 4, true);
        normals[t * 9 + k] = view.getFloat32(84 + t * 50 + (k % 3) * 4, true);
      }
      const attr = view.getUint16(84 + t * 50 + 48, true);
      if (attrs && attr & 0x8000) attrs[t] = attr;
    }
  } else {
    positions = [];
    normals = [];
    let normal = [0, 0, 0];
    for (const [, word, x, y, z] of new TextDecoder().decode(bytes).matchAll(/\b(normal|vertex)\s+(\S+)\s+(\S+)\s+(\S+)/g)) {
      if (word === "normal") normal = [Number(x), Number(y), Number(z)];
      else {
        positions.push(Number(x), Number(y), Number(z));
        normals.push(...normal);
      }
    }
  }
  if (!positions.length || positions.length % 9 || !positions.every(Number.isFinite)) {
    throw new Error(fileName + " is not an STL file with triangles");
  }
  const triangles = positions.length / 9;

  // Each part as { name, color, triangles }, in the order of the file.
  let slices = [{ name: fileName.replace(/\.stl$/i, ""), color: null, triangles }];
  const named = (meta?.parts ?? []).map((part) => (Array.isArray(part) ? part : [part.name, part.color, part.triangles]));
  if (named.length && named.every(([, , count]) => Number.isInteger(count) && count > 0) && named.reduce((sum, [, , count]) => sum + count, 0) === triangles) {
    slices = named.map(([name, color, count], i) => ({ name: name || "Part " + (i + 1), color: hexColor(color), triangles: count }));
  } else if (attrs?.some((attr) => attr !== 0)) {
    slices = [];
    for (let t = 0; t < triangles; t++) {
      const attr = attrs[t];
      if (t > 0 && attr === attrs[t - 1]) {
        slices.at(-1).triangles++;
        continue;
      }
      const color = attr ? [((attr >> 10) & 31) / 31, ((attr >> 5) & 31) / 31, (attr & 31) / 31] : null;
      slices.push({ name: "Part " + (slices.length + 1), color, triangles: 1 });
    }
  }
  let from = 0;
  const parts = slices.map(({ name, color, triangles: count }) => {
    const [start, end] = [from * 9, (from += count) * 9];
    return { name, color, positions: positions.slice(start, end), normals: normals.slice(start, end), indices: Uint32Array.from({ length: count * 3 }, (_, i) => i) };
  });
  const unit = meta?.unit ?? headerUnit;
  const metrics = computeMeshMetrics(parts);
  // Extrusions store local f32 vertices. Restore only the world-space references.
  const off = meta?.origin_offset ?? meta?.extrude?.origin_offset;
  if (Array.isArray(off) && off.length === 3 && off.every(Number.isFinite)) {
    for (const [i, axis] of ["x", "y", "z"].entries()) {
      metrics.origin[i] += off[i];
      for (const { bbox } of [metrics, ...metrics.parts]) {
        bbox["min_" + axis] += off[i];
        bbox["max_" + axis] += off[i];
      }
    }
  }
  return { format: "stl", unit: unit ?? "mm", unitAssumed: !unit, ...metrics };
}
