import assert from "node:assert/strict";
import { test } from "node:test";

import { deleteStoredDraft, loadStoredDraft, saveStoredDraft } from "./draft-store.js";

const KEY = "0123456789abcdef/S-201_PIER.dxf";
const FILE = "S-201_PIER.dxf";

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
        createObjectStore: (store) => (assert.equal(store, "drafts"), stores.set(store, new Map())),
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

test("draft bytes survive a round trip, overwrite and delete by content key", async () => {
  const idb = fakeIdb();
  assert.equal(await loadStoredDraft(KEY, idb), null);
  const before = Date.now();
  const bytes = new Uint8Array([1, 2, 3]);
  await saveStoredDraft(KEY, bytes.buffer, FILE, idb);
  bytes.fill(0);
  const { dxfBytes, fileName, savedAt } = await loadStoredDraft(KEY, idb);
  assert.equal(fileName, FILE);
  assert.ok(savedAt >= before && savedAt <= Date.now());
  assert.deepEqual(new Uint8Array(dxfBytes), new Uint8Array([1, 2, 3]));
  await saveStoredDraft(KEY, bytes, FILE, idb);
  assert.deepEqual((await loadStoredDraft(KEY, idb)).dxfBytes, bytes);
  assert.equal(await loadStoredDraft("fedcba9876543210/" + FILE, idb), null);
  await deleteStoredDraft(KEY, idb);
  assert.equal(await loadStoredDraft(KEY, idb), null);
  assert.deepEqual([...new Set(idb.opened)], ["cad-drafts-v1@1"]);
  assert.equal(idb.connections, 0);
});

test("missing or disabled IndexedDB rejects", async () => {
  await assert.rejects(loadStoredDraft(KEY, null), /IndexedDB is unavailable/);
  await assert.rejects(saveStoredDraft(KEY, new Uint8Array(), FILE, null), /IndexedDB is unavailable/);
  await assert.rejects(deleteStoredDraft(KEY, null), /IndexedDB is unavailable/);
  await assert.rejects(loadStoredDraft(KEY, fakeIdb({ openError: new Error("disabled") })), /disabled/);
});

test("quota failure preserves both the previous draft and the original error", async () => {
  const idb = fakeIdb();
  const original = new Uint8Array([1]);
  await saveStoredDraft(KEY, original, FILE, idb);
  idb.abortWith = new DOMException("full", "QuotaExceededError");
  await assert.rejects(saveStoredDraft(KEY, new Uint8Array([2]), FILE, idb), (e) => e === idb.abortWith);
  idb.abortWith = null;
  assert.deepEqual((await loadStoredDraft(KEY, idb)).dxfBytes, original);
  assert.equal(idb.connections, 0);
});
