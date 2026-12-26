/**
 * How the page reaches the engine: `cad serve` over HTTP when the page carries its session token,
 * and otherwise the same engine as WebAssembly in a Web Worker of this page.
 */

import { t } from "./i18n.js";

const abortError = () => new DOMException("Aborted", "AbortError");
const startWorker = () => new Worker(new URL("./wasm-worker.js", import.meta.url), { type: "module" });

class HttpTransport {
  mode = "http";
  /** Must match OPEN_BODY_LIMIT in src/serve.rs. */
  openLimit = 256 * 1024 * 1024;
  crashed = false;
  #token;

  constructor(token) {
    this.#token = token;
  }

  async request(path, options = {}) {
    const headers = { ...options.headers, Authorization: `Bearer ${this.#token}` };
    const res = await fetch(path, { ...options, headers });
    if (res.ok) return res;
    const text = await res.text();
    let message = text || `HTTP ${res.status}`;
    try {
      const { error } = JSON.parse(text);
      message = error.message ?? error;
    } catch {
      // Some rejections are plain text.
    }
    throw Object.assign(new Error(message), { status: res.status });
  }
}

/** What the Worker is sent for a request, and the buffers that move to it. */
async function serialize(id, path, { method = "GET", headers = {}, body }) {
  const message = { id, method, path, headers, body: null, parts: [] };
  const transfer = [];
  if (body instanceof FormData) {
    // Every field in the order it was appended: `paths` and `files` repeat, and pair up by it.
    for (const [name, value] of body) {
      if (typeof value === "string") {
        message.parts.push({ name, value });
      } else {
        const bytes = await value.arrayBuffer();
        message.parts.push({ name, filename: value.name, bytes });
        transfer.push(bytes);
      }
    }
  } else if (path.startsWith("/api/restore-draft?") && body instanceof ArrayBuffer) {
    // The banner retains the original snapshot until the engine accepts the restore.
    message.body = body.slice(0);
    transfer.push(message.body);
  } else if (body !== undefined) {
    message.body = body;
  }
  return [message, transfer];
}

const release = (job) => {
  job.options.signal?.removeEventListener("abort", job.onAbort);
  return job;
};

class WasmTransport {
  mode = "wasm";
  /** The engine takes what the memory of the browser holds. */
  openLimit = null;
  /** Whether the engine stopped while in use. Its drawings are gone: what the page holds is all there is. */
  crashed = false;
  #onWarmup;
  #onCrash;
  #worker = null;
  #initialized = false;
  #warming = false;
  #lastId = 0;
  /** Requests wait here in the order they came, but for the one viewport of each slot that waits beside them. */
  #queue = [];
  #pendingViewport = new Map();
  /** The one request the Worker is answering. */
  #inFlight = null;

  constructor({ onWarmup, onCrash }) {
    this.#onWarmup = onWarmup;
    this.#onCrash = onCrash;
    this.#boot();
  }

  request(path, options = {}) {
    return new Promise((resolve, reject) => {
      if (this.crashed) return reject(new Error(t("engineCrashed")));
      if (options.signal?.aborted) return reject(abortError());
      const job = { reqId: ++this.#lastId, path, options, resolve, reject, aborted: false };
      job.onAbort = () => this.#cancel(job);
      options.signal?.addEventListener("abort", job.onAbort, { once: true });
      if (path.startsWith("/api/viewport")) {
        // Only the newest view of a slot is worth drawing: the stage is "main", and another canvas names its own.
        job.slot = options.slot ?? "main";
        const stale = this.#pendingViewport.get(job.slot);
        if (stale) release(stale).reject(abortError());
        this.#pendingViewport.set(job.slot, job);
      } else {
        this.#queue.push(job);
      }
      this.#pump();
    });
  }

  #boot() {
    this.#worker = startWorker();
    this.#worker.onmessage = ({ data }) => this.#received(data);
    this.#worker.onerror = (e) => this.#failed(e.message ?? "the Worker did not load");
  }

  /** Send the next request, once the Worker has answered the last. */
  #pump() {
    if (this.#inFlight) return;
    if (!this.#worker) this.#boot();
    if (!this.#initialized) {
      this.#warming = true;
      this.#onWarmup(true);
      return;
    }
    const job = this.#queue.shift() ?? this.#pendingViewport.values().next().value;
    if (!job) return;
    if (this.#pendingViewport.get(job.slot) === job) this.#pendingViewport.delete(job.slot);
    this.#inFlight = job;
    this.#send(job);
  }

  async #send(job) {
    let sent;
    try {
      sent = await serialize(job.reqId, job.path, job.options);
    } catch (e) {
      // A file that can no longer be read.
      if (!job.aborted) release(job).reject(e);
      job.aborted = true;
    }
    if (job.aborted) {
      // Nothing went to the Worker, so no answer is owed.
      this.#inFlight = null;
      this.#pump();
      return;
    }
    this.#worker.postMessage(...sent);
  }

  #cancel(job) {
    job.reject(abortError());
    if (job === this.#inFlight) {
      // The Worker still answers it. That answer is dropped before the next request goes.
      job.aborted = true;
    } else if (this.#pendingViewport.get(job.slot) === job) {
      this.#pendingViewport.delete(job.slot);
    } else {
      this.#queue.splice(this.#queue.indexOf(job), 1);
    }
  }

  #received(data) {
    if (data.type === "ready") {
      this.#initialized = true;
      this.#calm();
      this.#pump();
    } else if (data.type === "boot-error" || data.type === "fatal") {
      this.#failed(data.message);
    } else if (data.id === this.#inFlight?.reqId) {
      const job = this.#inFlight;
      this.#inFlight = null;
      if (job.aborted) {
        // Given up while the Worker answered it.
      } else if (data.ok) {
        release(job).resolve(new Response(data.body, { headers: data.headers }));
      } else {
        const message = data.code === "font_load_failed" ? t("fontLoadError") : data.message;
        release(job).reject(Object.assign(new Error(message), { status: data.status }));
      }
      this.#pump();
    }
  }

  #calm() {
    if (this.#warming) this.#onWarmup(false);
    this.#warming = false;
  }

  /** The Worker is lost: one that never started is started again by the next request, one in use is not. */
  #failed(cause) {
    if (this.crashed) return;
    console.error("cad engine:", cause);
    this.#worker?.terminate();
    const waiting = [this.#inFlight, ...this.#queue, ...this.#pendingViewport.values()].filter((job) => job && !job.aborted);
    this.#inFlight = null;
    this.#queue = [];
    this.#pendingViewport.clear();
    this.#calm();
    if (this.#initialized) {
      // A new engine would count its tabs from t1 again, under the tabs the page still shows.
      this.crashed = true;
    } else {
      this.#worker = null;
    }
    const message = this.crashed ? t("engineCrashed") : t("engineBootError");
    for (const job of waiting) release(job).reject(new Error(message));
    if (this.crashed) this.#onCrash(t("engineCrashed"));
  }
}

/**
 * The transport of this page. `onWarmup(busy)` tells when a request waits for the engine of the
 * page to start, and `onCrash(message)` that this engine stopped while in use.
 */
export function createTransport(hooks) {
  const token = document.querySelector('meta[name="cad-token"]')?.content ?? "";
  return token && token !== "__CAD_TOKEN__" ? new HttpTransport(token) : new WasmTransport(hooks);
}
