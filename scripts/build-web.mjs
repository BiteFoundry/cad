// Build the page without a server into dist/web/: the same web/ that `cad serve` embeds, with the
// engine as WebAssembly, and the sample drawings and the STEP / IGES reader of vendor/ beside it.
// With --serve [port], show what was built at http://127.0.0.1:<port>/cad/ under the headers of
// bitefoundry.dev/cad/.
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, readFileSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { brotliCompressSync, gzipSync } from "node:zlib";
import { OCCT_VENDOR_DIR, OCCT_VERSION, stageOcctVendor } from "./patch-occt-csp.mjs";

/** Must match the `wasm-bindgen` of crates/cad-wasm/Cargo.toml, whose glue the CLI writes. */
const WASM_BINDGEN = "0.2.131";
const CAD_CSP = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; "
  + "img-src 'self' blob: data:; connect-src 'self'; worker-src 'self'; frame-ancestors 'none'; "
  + "base-uri 'self'; form-action 'self'";
const TYPES = {
  ".html": "text/html; charset=utf-8", ".css": "text/css; charset=utf-8", ".js": "text/javascript; charset=utf-8",
  ".json": "application/json", ".wasm": "application/wasm", ".ttf": "font/ttf", ".txt": "text/plain; charset=utf-8",
  ".step": "model/step", ".stp": "model/step", ".stl": "model/stl",
};
/** What dist/web/ holds beside pkg/, each as `[from, to]`: the page, its font, and the samples of web/samples/manifest.json. */
const COPIES = [
  ...["index.html", "styles.css", "app.js", "cadv.js", "geom2d.js", "i18n.js", "stl.js", "viewer3d.js", "step-worker.js", "transport.js", "wasm-worker.js", "samples", "fonts/cad-kr.ttf", "fonts/OFL.txt"]
    .map((name) => [`web/${name}`, name]),
  ...["demo-office-rev1.dxf", "demo-office-rev2.dxf", "sample-bridge-pier.dxf", "demo-sheets/A-101_1F.dxf", "demo-sheets/A-102_2F.dxf", "demo-sheets/S-201_PIER.dxf"]
    .map((name) => [`fixtures/local/${name}`, `samples/${name}`]),
  ["fixtures/open/contoso-cc0/Ground.dwg", "samples/Ground.dwg"],
];

const root = resolve(fileURLToPath(import.meta.url), "../..");
const dist = join(root, "dist", "web");

function run(command, args, env = process.env) {
  const { status, error } = spawnSync(command, args, { cwd: root, env, stdio: "inherit" });
  if (error || status !== 0) {
    console.error(`${command} ${args[0]} failed`);
    process.exit(1);
  }
}

function build() {
  if (spawnSync("wasm-bindgen", ["--version"], { encoding: "utf8" }).stdout?.trim() !== `wasm-bindgen ${WASM_BINDGEN}`) {
    console.error(`wasm-bindgen ${WASM_BINDGEN} is needed: cargo binstall wasm-bindgen-cli@${WASM_BINDGEN}`);
    process.exit(1);
  }
  const cargo = ["build", "--locked", "--manifest-path", "crates/cad-wasm/Cargo.toml", "--target", "wasm32-unknown-unknown", "--profile", "wasm-release"];
  run("cargo", cargo, { ...process.env, RUSTC_WRAPPER: "" });
  const target = process.env.CARGO_TARGET_DIR ?? join(root, "target");
  const built = join(target, "wasm32-unknown-unknown", "wasm-release", "cad_wasm.wasm");
  run("wasm-bindgen", ["--target", "web", "--no-typescript", "--remove-name-section", "--out-dir", join(dist, "pkg"), built]);
  const wasm = join(dist, "pkg", "cad_wasm_bg.wasm");
  if (!spawnSync("wasm-opt", ["--version"]).error) run("wasm-opt", ["-Oz", "-o", wasm, wasm]);
  const bytes = readFileSync(wasm);
  const size = (label, count) => `${label} ${count.toLocaleString("en-US")} B (${(count / 1024 / 1024).toFixed(2)} MiB)`;
  console.log(["cad_wasm_bg.wasm:", size("raw", bytes.length), size("gzip", gzipSync(bytes).length), size("brotli", brotliCompressSync(bytes).length)].join(" "));
  for (const [from, to] of COPIES) cpSync(join(root, from), join(dist, to), { recursive: true });
  stageOcctVendor({ cacheDir: join(target, "vendor", `occt-${OCCT_VERSION}`), outDir: join(dist, "vendor", OCCT_VENDOR_DIR) });
  console.log(`built ${dist}`);
}

function serve(port) {
  if (!existsSync(join(dist, "pkg", "cad_wasm_bg.wasm"))) {
    console.error("nothing is built yet: run node scripts/build-web.mjs first");
    process.exit(1);
  }
  createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    if (url.pathname === "/cad") {
      res.writeHead(301, { location: `/cad/${url.search}` }).end();
      return;
    }
    const name = url.pathname.startsWith("/cad/") ? url.pathname.slice("/cad/".length) || "index.html" : "";
    const file = resolve(dist, name);
    // Only the files below dist/web/ are served.
    if (!name || !file.startsWith(dist + sep) || !existsSync(file) || !statSync(file).isFile()) {
      res.writeHead(404, { "content-type": "text/plain" }).end("not found");
      return;
    }
    // The glue and the .wasm keep their names from build to build, so they are asked for again each time.
    // What is below vendor/ has its version in its path.
    const cache = name.startsWith("fonts/") || name.startsWith("vendor/") ? "public, max-age=31536000, immutable"
      : name.startsWith("samples/") && !name.endsWith(".json") ? "public, max-age=86400" : "public, max-age=0, must-revalidate";
    res.writeHead(200, {
      "content-type": TYPES[extname(file)] ?? "application/octet-stream",
      "content-security-policy": CAD_CSP,
      "cache-control": cache,
    }).end(readFileSync(file));
  }).listen(port, "127.0.0.1", () => console.log(`http://127.0.0.1:${port}/cad/`));
}

const at = process.argv.indexOf("--serve");
if (at < 0) build();
else serve(Number(process.argv[at + 1] ?? 18448));
