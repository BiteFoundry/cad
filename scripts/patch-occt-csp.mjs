// Stages occt-import-js (LGPL-2.1) for the page: the upstream .wasm as published, and its JS glue with
// the two embind functions that compile invokers from strings rewritten as closures, so the glue runs
// under the Content-Security-Policy of /cad/ (no 'unsafe-eval').
//
//   node scripts/patch-occt-csp.mjs                    stage into dist/web/vendor/occt-0.0.23-csp1/
//   node patch-occt-csp.mjs <occt-import-js.js> <out>  patch one glue file, e.g. of a rebuilt library
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";

export const OCCT_VERSION = "0.0.23";
export const OCCT_VENDOR_DIR = "occt-0.0.23-csp1";
export const UPSTREAM_SHA256 = {
  "occt-import-js.js": "3fb44ce11d00611f9b3f3c5775d520ebab48930c1f08279b7b1316f05f0d3379",
  "occt-import-js.wasm": "33391fc9d94ea5c869a6718488bf0a9a464222bac9bdc764dfe1690cef281952",
};
const OCCT_IMPORT_JS_COMMIT = "c2148e54b456b571238d35cac037d304053d64b2";
const OCCT_COMMIT = "d2abb6d844231cb8f29be6894440874a4700e4a5";
const PATCH_DATE = "2026-12-25";
const SOURCE_URL = "https://bitefoundry.dev/cad/vendor/" + OCCT_VENDOR_DIR + "/source";

const BANNER = [
  "/*!",
  " * MODIFIED FILE: notice under the GNU Lesser General Public License 2.1, section 2(b).",
  " *",
  " * This is occt-import-js.js of occt-import-js " + OCCT_VERSION + " (LGPL-2.1, https://github.com/kovacsv/occt-import-js,",
  " * commit " + OCCT_IMPORT_JS_COMMIT + "), changed by BiteFoundry on " + PATCH_DATE + ".",
  " *",
  " * The change: the two Emscripten embind functions that compiled their invokers from strings with",
  " * new Function (craftInvokerFunction and __emval_get_method_caller) build closures instead, so this file",
  " * runs under a Content-Security-Policy without 'unsafe-eval'. Nothing else differs, and",
  " * occt-import-js.wasm beside it is the unmodified upstream binary.",
  " *",
  " * patch-occt-csp.mjs, which makes the change, NOTICE.txt and the license texts are served beside this file.",
  " */",
  "",
].join("\n");

/** Each is [first text of the part to replace, its last text, the closure that takes its place]. */
const REWRITES = [
  [ // craftInvokerFunction
    "let[args,invokerFnBody]=createJsInvoker(",
    "return createNamedFunction(humanName,invokerFn)}",
    "var invokerFn=function(...args){var destructors=needsDestructorStack?[]:null;var wired=[cppTargetFunc];"
    + "if(isClassMethodFunc){wired.push(argTypes[1][\"toWireType\"](destructors,this))}"
    + "for(var i=0;i<argCount-2;++i){wired.push(argTypes[i+2][\"toWireType\"](destructors,args[i]))}"
    + "var rv=cppInvokerFunc(...wired);"
    + "if(needsDestructorStack){runDestructors(destructors)}else{for(var i=isClassMethodFunc?1:2;i<argTypes.length;++i){"
    + "var dtor=argTypes[i].destructorFunction;if(dtor!==null){dtor(wired[isClassMethodFunc?i:i-1])}}}"
    + "if(returns){return argTypes[0][\"fromWireType\"](rv)}};"
    + "return createNamedFunction(humanName,invokerFn)}",
  ],
  [ // __emval_get_method_caller
    "var functionBody=`return function (obj, func, destructorsRef, args) {",
    "var invokerFunction=newFunc(Function,params)(...args);",
    "var invokerFunction=function(obj,func,destructorsRef,args){var argv=[];var offset=0;"
    + "for(var i=0;i<argCount;++i){argv.push(types[i].readValueFromPointer(args+offset));offset+=types[i].argPackAdvance}"
    + "var rv=kind===1?new func(...argv):kind===0?func.call(obj,...argv):func.call(...argv);"
    + "if(!retType.isVoid){return emval_returnValue(retType,destructorsRef,rv)}};",
  ],
];

/** The glue of occt-import-js `OCCT_VERSION` with no code generated from strings, under the modification notice. */
export function patchOcctJs(rawJs) {
  let js = rawJs;
  for (const [first, last, closure] of REWRITES) {
    const from = js.indexOf(first);
    const to = js.indexOf(last, from);
    if (from < 0 || to < 0) throw new Error("this is not the occt-import-js.js of " + OCCT_VERSION + ": an embind invoker was not found");
    js = js.slice(0, from) + closure + js.slice(to + last.length);
  }
  return BANNER + js;
}

const OCCT_LGPL_EXCEPTION = [
  "Open CASCADE exception (version 1.0) to GNU LGPL version 2.1.",
  "",
  "The object code (i.e. not a source) form of a \"work that uses the Library\"",
  "can incorporate material from a header file that is part of the Library.",
  "As a special exception to the GNU Lesser General Public License version 2.1,",
  "you may distribute such object code incorporating material from header files",
  "provided with the Open CASCADE Technology libraries (including code of CDL",
  "generic classes) under terms of your choice, provided that you give",
  "prominent notice in supporting documentation to this code that it makes use",
  "of or is based on facilities provided by the Open CASCADE Technology software.",
  "",
].join("\n");

const NOTICE = [
  "occt-import-js " + OCCT_VERSION + " in the BiteFoundry CAD viewer",
  "=====================================================",
  "",
  "The STEP and IGES reader of this page is occt-import-js, which is built on Open CASCADE Technology (OCCT).",
  "Both are free software under the GNU Lesser General Public License 2.1; OCCT adds the Open CASCADE",
  "exception. The viewer itself (MIT) loads the library as a separate file, in a Web Worker, and holds no part of it.",
  "",
  "MODIFICATION NOTICE (LGPL-2.1 section 2)",
  "  occt-import-js.js was changed by BiteFoundry on " + PATCH_DATE + ": the two Emscripten embind functions that",
  "  compiled invokers from strings (craftInvokerFunction, __emval_get_method_caller) build closures instead,",
  "  so the file runs under a Content-Security-Policy without 'unsafe-eval'. patch-occt-csp.mjs in this",
  "  directory is the complete change. occt-import-js.wasm is the unmodified upstream binary.",
  "",
  "Exact versions",
  "  occt-import-js " + OCCT_VERSION + "   https://github.com/kovacsv/occt-import-js   commit " + OCCT_IMPORT_JS_COMMIT,
  "  OCCT                    https://github.com/Open-Cascade-SAS/OCCT    commit " + OCCT_COMMIT,
  "  sha256 occt-import-js.js (upstream, before the change)  " + UPSTREAM_SHA256["occt-import-js.js"],
  "  sha256 occt-import-js.wasm                              " + UPSTREAM_SHA256["occt-import-js.wasm"],
  "",
  "Corresponding source (LGPL-2.1 sections 4 and 6)",
  "  " + SOURCE_URL,
  "  holds occt-import-js-" + OCCT_VERSION + "-src.tar.gz, occt-" + OCCT_COMMIT.slice(0, 7) + "-src.tar.gz and patch-occt-csp.mjs.",
  "  Written offer: for three years from the date you received this library, BiteFoundry sends the same",
  "  source to anyone who asks at hello@bitefoundry.dev, for no more than the cost of sending it.",
  "",
  "Rebuilding and replacing the library",
  "  1. Unpack occt-import-js-" + OCCT_VERSION + "-src.tar.gz and put the OCCT source in its occt/ directory.",
  "  2. Build with Emscripten as the upstream README and tools/ describe (the wasm Release target), which",
  "     gives occt-import-js.js and occt-import-js.wasm.",
  "  3. node patch-occt-csp.mjs occt-import-js.js occt-import-js.patched.js",
  "  4. Rename occt-import-js.patched.js to occt-import-js.js and serve it alongside occt-import-js.wasm",
  "     in this directory. The viewer loads both by name from here and needs no rebuild of its own.",
  "",
  "Licenses: license.occt-import-js.txt, license.occt.txt, OCCT_LGPL_EXCEPTION.txt (in this directory).",
  "",
].join("\n");

/** The files of a .tgz named in `names`, by name. */
function untar(tgz, names) {
  const tar = gunzipSync(tgz);
  const found = {};
  for (let at = 0; at + 512 <= tar.length;) {
    const name = tar.toString("utf8", at, at + 100).replace(/\0[^]*$/, "");
    const size = parseInt(tar.toString("latin1", at + 124, at + 136), 8) || 0;
    if (names.includes(name)) found[name] = tar.subarray(at + 512, at + 512 + size);
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return found;
}

const root = resolve(fileURLToPath(import.meta.url), "../..");

/**
 * Write the vendor directory of the page into `outDir` from the npm package kept in `cacheDir`, which is
 * fetched once. The upstream glue and .wasm are checked against UPSTREAM_SHA256 on every run.
 */
export function stageOcctVendor({
  cacheDir = join(root, "target", "vendor", "occt-" + OCCT_VERSION),
  outDir = join(root, "dist", "web", "vendor", OCCT_VENDOR_DIR),
} = {}) {
  const tgz = join(cacheDir, "occt-import-js-" + OCCT_VERSION + ".tgz");
  if (!existsSync(tgz)) {
    mkdirSync(cacheDir, { recursive: true });
    const { status, error } = spawnSync("npm pack occt-import-js@" + OCCT_VERSION + " --silent", { cwd: cacheDir, shell: true, stdio: ["ignore", "ignore", "inherit"] });
    if (error || status !== 0 || !existsSync(tgz)) throw new Error("npm pack occt-import-js@" + OCCT_VERSION + " failed in " + cacheDir);
  }
  const names = ["occt-import-js.js", "occt-import-js.wasm", "license.occt-import-js.txt", "license.occt.txt"];
  const files = untar(readFileSync(tgz), names.map((name) => "package/dist/" + name));
  for (const [name, want] of Object.entries(UPSTREAM_SHA256)) {
    const got = createHash("sha256").update(files["package/dist/" + name] ?? "").digest("hex");
    if (got !== want) throw new Error(name + " in " + tgz + " has sha256 " + got + ", expected " + want + "; delete the file to fetch it again");
  }
  mkdirSync(outDir, { recursive: true });
  for (const name of names) {
    const bytes = files["package/dist/" + name];
    writeFileSync(join(outDir, name), name === "occt-import-js.js" ? patchOcctJs(bytes.toString("utf8")) : bytes);
  }
  writeFileSync(join(outDir, "OCCT_LGPL_EXCEPTION.txt"), OCCT_LGPL_EXCEPTION);
  writeFileSync(join(outDir, "NOTICE.txt"), NOTICE);
  copyFileSync(fileURLToPath(import.meta.url), join(outDir, "patch-occt-csp.mjs"));
  return outDir;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [from, to] = process.argv.slice(2);
  if (from && to) writeFileSync(to, patchOcctJs(readFileSync(from, "utf8")));
  else console.log("staged " + stageOcctVendor());
}
