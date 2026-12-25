// Markups kept in this browser for the page without a server: one IndexedDB object store, keyed by
// the content key of a drawing, `<sha256[..16]>/<file_name>`. Each call opens the database, runs
// one transaction and closes it again; it resolves when the transaction completed and rejects with
// a plain Error otherwise.

const DB_NAME = "bitefoundry-cad-v1";
const STORE = "markups";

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
  } catch (cause) {
    throw new Error(`IndexedDB ${mode} failed: ${cause?.message ?? cause}`);
  } finally {
    db?.close();
  }
}

/** What was saved under `key` as `{ markup, photos, savedAt }`, or null. */
export async function loadStoredMarkup(key, idb = globalThis.indexedDB) {
  return (await inStore(idb, "readonly", (store) => store.get(key))) ?? null;
}

/** Keep `markup` and `photos`, the JPEG bytes of each photo as an ArrayBuffer by file name, under `key`. */
export async function saveStoredMarkup(key, markup, photos, idb = globalThis.indexedDB) {
  await inStore(idb, "readwrite", (store) => store.put({ markup, photos, savedAt: Date.now() }, key));
}

export async function deleteStoredMarkup(key, idb = globalThis.indexedDB) {
  await inStore(idb, "readwrite", (store) => store.delete(key));
}
