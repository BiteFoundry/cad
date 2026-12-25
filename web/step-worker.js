// Classic Worker of the page: reads STEP and IGES into the model of stl.js. The reader is
// occt-import-js (LGPL-2.1), fetched from ./vendor/ for the first file; no part of it is in this file.
//
//   in   { id, format: "step" | "iges", bytes: Uint8Array, fileName }
//   out  { id, ok: true, model }, its typed arrays transferred, or { id, ok: false, error }

let ready;

/** The library, loaded once. A load that fails is forgotten, so the next file tries again. */
function occt() {
  ready ??= (async () => {
    if (typeof occtimportjs === "undefined") importScripts("./vendor/occt-0.0.23-csp1/occt-import-js.js");
    return occtimportjs({ locateFile: (p) => "./vendor/occt-0.0.23-csp1/" + p });
  })().catch(() => {
    ready = undefined;
    throw new Error("Could not load the STEP / IGES reader. Check your connection and try again.");
  });
  return ready;
}

/** The library gives colours in linear RGB; the model holds them as sRGB, as CSS does. */
const srgb = (c) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);

self.onmessage = async ({ data: { id, format, bytes, fileName } }) => {
  try {
    const lib = await occt();
    const read = format === "iges" ? lib.ReadIgesFile : lib.ReadStepFile;
    const result = read(bytes, { linearUnit: "millimeter" });
    if (!result?.success) throw new Error(fileName + " could not be read as " + format.toUpperCase());
    const raw = result.meshes.filter((mesh) => mesh.index.array.length).map((mesh, i) => ({
      name: mesh.name || "Part " + (i + 1),
      color: mesh.color?.map(srgb),
      positions: mesh.attributes.position.array,
      normals: mesh.attributes.normal?.array,
      indices: mesh.index.array,
    }));
    if (!raw.length) throw new Error(fileName + " has no surfaces or solids to show");
    const model = { format, unit: "mm", unitAssumed: false, ...computeMeshMetrics(raw) };
    self.postMessage({ id, ok: true, model }, model.parts.flatMap((part) => [part.positions.buffer, part.normals.buffer, part.indices.buffer]));
  } catch (error) {
    self.postMessage({ id, ok: false, error: String(error?.message ?? error) });
  }
};

// The same function as in stl.js, which this classic Worker cannot import.
function computeMeshMetrics(rawParts) {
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
