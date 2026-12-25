import assert from "node:assert/strict";
import { test } from "node:test";

import { deleteStoredMarkup, loadStoredMarkup, saveStoredMarkup } from "./markup-store.js";

const KEY = "0123456789abcdef/S-201_PIER.dxf";
const MARKUP = { version: 1, unit: "mm", defects: [{ id: "C-01", kind: "C", photo_path: "photos/c-01.jpg" }] };

/**
 * As much of IndexedDB as the store uses. Values are structured-cloned in and out as a browser does,
 * and events fire after the caller had its turn to set handlers. With `openError` no database opens;
 * while `abortWith` is set, a transaction aborts with it and writes nothing.
 */
function fakeIdb({ openError } = {}) {
  const stores = new Map();
  const fake = { opened: [], connections: 0, abortWith: null };
  fake.open = (name, version) => {
    const request = { result: undefined, error: null };
    queueMicrotask(() => {
      if (openError) {
        request.error = openError;
        request.onerror();
        return;
      }
      fake.opened.push(`${name}@${version}`);
      fake.connections += 1;
      request.result = {
        createObjectStore: (store) => stores.set(store, new Map()),
        close: () => { fake.connections -= 1; },
        transaction(store, mode) {
          const rows = new Map(stores.get(store));
          const tx = { error: null };
          const done = (result) => ({ result, error: null });
          tx.objectStore = () => ({
            get: (key) => done(structuredClone(rows.get(key))),
            put: (value, key) => (assert.equal(mode, "readwrite"), rows.set(key, structuredClone(value)), done(key)),
            delete: (key) => (assert.equal(mode, "readwrite"), rows.delete(key), done(undefined)),
          });
          queueMicrotask(() => {
            if (fake.abortWith) {
              tx.error = fake.abortWith;
              tx.onabort?.();
            } else {
              stores.set(store, rows);
              tx.oncomplete?.();
            }
          });
          return tx;
        },
      };
      if (!stores.size) request.onupgradeneeded();
      request.onsuccess();
    });
    return request;
  };
  return fake;
}

test("a saved markup comes back with the bytes of its photos", async () => {
  const idb = fakeIdb();
  const jpeg = Uint8Array.from([0xff, 0xd8, 0xff, 0xe0, 0, 16, 0x4a, 0x46, 0xff, 0xd9]);
  const before = Date.now();
  await saveStoredMarkup(KEY, MARKUP, { "photos/c-01.jpg": jpeg.buffer }, idb);
  const stored = await loadStoredMarkup(KEY, idb);

  assert.deepEqual(Object.keys(stored).sort(), ["markup", "photos", "savedAt"]);
  assert.deepEqual(stored.markup, MARKUP);
  assert.deepEqual(Object.keys(stored.photos), ["photos/c-01.jpg"]);
  assert.ok(stored.photos["photos/c-01.jpg"] instanceof ArrayBuffer);
  assert.deepEqual(new Uint8Array(stored.photos["photos/c-01.jpg"]), jpeg);
  assert.ok(stored.savedAt >= before && stored.savedAt <= Date.now());
  assert.deepEqual(idb.opened, ["bitefoundry-cad-v1@1", "bitefoundry-cad-v1@1"]);
  assert.equal(idb.connections, 0);
});

test("saving again under a key replaces what was there, and other keys are apart", async () => {
  const idb = fakeIdb();
  await saveStoredMarkup(KEY, MARKUP, {}, idb);
  await saveStoredMarkup(KEY, { ...MARKUP, defects: [] }, {}, idb);
  assert.deepEqual((await loadStoredMarkup(KEY, idb)).markup.defects, []);
  assert.equal(await loadStoredMarkup("fedcba9876543210/S-201_PIER.dxf", idb), null);
});

test("a key that was never saved loads as null", async () => {
  assert.equal(await loadStoredMarkup(KEY, fakeIdb()), null);
});

test("a deleted key loads as null", async () => {
  const idb = fakeIdb();
  await saveStoredMarkup(KEY, MARKUP, {}, idb);
  await deleteStoredMarkup(KEY, idb);
  assert.equal(await loadStoredMarkup(KEY, idb), null);
  // Deleting what is not there is no failure.
  await deleteStoredMarkup(KEY, idb);
});

test("without IndexedDB every call rejects", async () => {
  assert.equal(globalThis.indexedDB, undefined);
  const unavailable = { name: "Error", message: "IndexedDB is unavailable" };
  await assert.rejects(loadStoredMarkup(KEY), unavailable);
  await assert.rejects(saveStoredMarkup(KEY, MARKUP, {}), unavailable);
  await assert.rejects(deleteStoredMarkup(KEY), unavailable);
  await assert.rejects(saveStoredMarkup(KEY, MARKUP, {}, null), unavailable);
});

test("an aborted transaction rejects, writes nothing and leaves no connection open", async () => {
  const idb = fakeIdb();
  await saveStoredMarkup(KEY, MARKUP, {}, idb);
  idb.abortWith = new RangeError("QuotaExceededError");
  const aborted = (mode) => ({ name: "Error", message: `IndexedDB ${mode} failed: QuotaExceededError` });
  await assert.rejects(saveStoredMarkup(KEY, { ...MARKUP, defects: [] }, {}, idb), aborted("readwrite"));
  await assert.rejects(deleteStoredMarkup(KEY, idb), aborted("readwrite"));
  await assert.rejects(loadStoredMarkup(KEY, idb), aborted("readonly"));
  assert.equal(idb.connections, 0);

  idb.abortWith = null;
  assert.deepEqual((await loadStoredMarkup(KEY, idb)).markup, MARKUP);
});

test("a database that does not open rejects", async () => {
  const idb = fakeIdb({ openError: new RangeError("storage is disabled") });
  await assert.rejects(saveStoredMarkup(KEY, MARKUP, {}, idb), { name: "Error", message: "IndexedDB readwrite failed: storage is disabled" });
  await assert.rejects(loadStoredMarkup(KEY, idb), { name: "Error", message: "IndexedDB readonly failed: storage is disabled" });
});

test("a markup that cannot be cloned rejects as any other failure", async () => {
  const idb = fakeIdb();
  await assert.rejects(saveStoredMarkup(KEY, { ...MARKUP, onChange() {} }, {}, idb), { name: "Error", message: /^IndexedDB readwrite failed: / });
  assert.equal(idb.connections, 0);
});
