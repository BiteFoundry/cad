// Recovery DXF snapshots keyed by the original drawing’s content_key.
const DB_NAME = "cad-drafts-v1";
const STORE = "drafts";

/** The result of the request `work` makes on the store, once its `mode` transaction completed. */
async function inStore(idb, mode, work) {
  if (!idb) throw new Error("IndexedDB is unavailable");
  let db;
  try {
    db = await new Promise((resolve, reject) => {
      const request = idb.open(DB_NAME, 1);
      request.onupgradeneeded = () => request.result.createObjectStore(STORE);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(STORE, mode);
      const request = work(tx.objectStore(STORE));
      tx.oncomplete = () => resolve(request.result);
      tx.onerror = tx.onabort = () => reject(tx.error ?? request.error);
    });
  } finally {
    db?.close();
  }
}

export async function loadStoredDraft(key, idb = globalThis.indexedDB) {
  return (await inStore(idb, "readonly", (store) => store.get(key))) ?? null;
}

export async function saveStoredDraft(key, dxfBytes, fileName, idb = globalThis.indexedDB) {
  await inStore(idb, "readwrite", (store) => store.put({ dxfBytes, fileName, savedAt: Date.now() }, key));
}

export async function deleteStoredDraft(key, idb = globalThis.indexedDB) {
  await inStore(idb, "readwrite", (store) => store.delete(key));
}
