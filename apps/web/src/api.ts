import type { components, paths } from "./api.generated";

export type Intent = components["schemas"]["Intent"];
export type CollectionStats = components["schemas"]["CollectionStats"];
export type IngestJob = components["schemas"]["IngestJob"];
export type IngestResultPage = components["schemas"]["IngestResultPage"];
export type JobAction = "cancel" | "resume";
export type SearchResult = components["schemas"]["SearchResult"];
export type MovieSearchResult = components["schemas"]["MovieSearchResult"];
export type MultiSearchResult = components["schemas"]["MultiSearchResult"];
export type QueryCombination = components["schemas"]["QueryCombination"];
export type ExactMatch = components["schemas"]["ExactMatch"];
export type CopyCandidate = components["schemas"]["CopyCandidate"];
export type RegionalMatch = components["schemas"]["RegionalMatch"];
export type RegionalAlignment = components["schemas"]["RegionalAlignment"];
export type AssetOccurrencePage = components["schemas"]["AssetOccurrencePage"];
export interface OccurrenceCursor {
  offset: number;
  generation: number;
}
export type SearchProgress = Extract<SearchJob["state"], "queued" | "running">;

type Routes = paths;
export type LocalModel = components["schemas"]["LocalModel"];
export type ModelInventory = Routes["/v1/models"]["get"]["responses"][200]["content"]["application/json"];
type IngestSubmission = Routes["/v1/ingest"]["post"]["requestBody"]["content"]["application/json"];
type IngestAccepted = components["schemas"]["IngestAccepted"];
type Collections = Routes["/v1/collections"]["get"]["responses"][200]["content"]["application/json"];
type CollectionInput = Routes["/v1/collections"]["post"]["requestBody"]["content"]["application/json"];
type CollectionCreation = components["schemas"]["CollectionCreation"];
type Capabilities = Routes["/v1/capabilities"]["get"]["responses"][200]["content"]["application/json"];
type IndexStats = Routes["/v1/index/stats"]["get"]["responses"][200]["content"]["application/json"];
type SearchAccepted = Routes["/v1/search"]["post"]["responses"][202]["content"]["application/json"];
type SearchJob = components["schemas"]["SearchJob"];

export interface IndexDetails {
  collections: Collections;
  capabilities: Capabilities;
  stats: IndexStats;
}

async function request<T>(path: string, options: RequestInit): Promise<T> {
  const response = await fetch(path, options);
  if (!response.ok) {
    const message: unknown = await response.json();
    if (typeof message === "object" && message !== null && "error" in message) {
      const detail = message.error;
      if (typeof detail === "object" && detail !== null && "message" in detail && typeof detail.message === "string") {
        throw new Error(detail.message);
      }
    }
    throw new Error("The local index could not complete this request.");
  }
  return response.json() as Promise<T>;
}

export function createCollection(name: string, signal: AbortSignal): Promise<CollectionCreation> {
  const body: CollectionInput = { name };
  return request<CollectionCreation>("/v1/collections", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    signal,
  });
}

export function readCollectionStats(name: string, signal: AbortSignal): Promise<CollectionStats> {
  return request<CollectionStats>("/v1/collections/" + encodeURIComponent(name) + "/stats", { signal });
}

export async function readIndex(signal: AbortSignal): Promise<IndexDetails> {
  const [capabilities, collections, stats] = await Promise.all([
    request<Capabilities>("/v1/capabilities", { signal }),
    request<Collections>("/v1/collections", { signal }),
    request<IndexStats>("/v1/index/stats", { signal }),
  ]);
  return { capabilities, collections, stats };
}

export function searchImage(
  image: File,
  intent: Intent,
  collection: string,
  limit: number,
  signal: AbortSignal,
): Promise<SearchResult | MovieSearchResult> {
  const body = new FormData();
  body.set("image", image);
  const query = new URLSearchParams({ intent, collection, limit: String(limit) });
  return request<SearchResult | MovieSearchResult>("/v1/search?" + query.toString(), { method: "POST", body, signal });
}

export async function searchRegions(
  image: File,
  collection: string,
  limit: number,
  signal: AbortSignal,
  onProgress: (state: SearchProgress) => void,
): Promise<SearchResult> {
  const body = new FormData();
  body.set("image", image);
  const query = new URLSearchParams({ intent: "partial", collection, limit: String(limit), async: "true" });
  const { id } = await request<SearchAccepted>("/v1/search?" + query.toString(), { method: "POST", body, signal });
  const path = "/v1/search/" + encodeURIComponent(String(id));
  try {
    await waitForSearch(path, signal, onProgress);
    const job = await request<SearchJob>(path, { signal });
    if (job.state === "finished" && job.result && "intent" in job.result && job.result.intent === "partial") return job.result;
    if (job.state === "failed") throw new Error(job.error?.message ?? "The regional search failed.");
    if (job.state === "cancelled") throw new Error("The regional search was cancelled.");
    throw new Error("The connection to the regional search was interrupted. Try searching again.");
  } catch (failure) {
    // The original signal may already be aborted when the daemon needs the cancellation request.
    void fetch(path, { method: "DELETE", keepalive: true }).catch(() => undefined);
    throw failure;
  }
}

function waitForSearch(
  path: string,
  signal: AbortSignal,
  onProgress: (state: SearchProgress) => void,
): Promise<void> {
  signal.throwIfAborted();
  return new Promise((resolve, reject) => {
    const events = new EventSource(path + "/events");
    const timeout = window.setTimeout(done, 120_000);

    function close() {
      events.close();
      window.clearTimeout(timeout);
      signal.removeEventListener("abort", abort);
    }

    function done() {
      close();
      resolve();
    }

    function abort() {
      close();
      reject(signal.reason);
    }

    signal.addEventListener("abort", abort, { once: true });
    events.onerror = done;
    events.addEventListener("state", (event: MessageEvent<string>) => {
      let update: unknown;
      try {
        update = JSON.parse(event.data);
      } catch {
        done();
        return;
      }
      if (typeof update !== "object" || update === null || !("state" in update)) return;
      const state = update.state;
      if (state === "queued" || state === "running") onProgress(state);
      if (state === "finished" || state === "failed" || state === "cancelled") done();
    });
  });
}

export function searchImages(
  images: File[],
  intent: MultiSearchResult["intent"],
  collection: string,
  limit: number,
  combination: QueryCombination,
  signal: AbortSignal,
): Promise<MultiSearchResult> {
  const body = new FormData();
  images.forEach((image) => body.append("image", image));
  const query = new URLSearchParams({ intent, collection, limit: String(limit), combine: combination });
  return request<MultiSearchResult>("/v1/search?" + query.toString(), { method: "POST", body, signal });
}

export function readModelInventory(after: string | undefined, signal: AbortSignal): Promise<ModelInventory> {
  const query = after ? "?" + new URLSearchParams({ after }).toString() : "";
  return request<ModelInventory>("/v1/models" + query, { signal });
}

export function submitIngestManifest(input: IngestSubmission, signal: AbortSignal): Promise<IngestAccepted> {
  return request<IngestAccepted>("/v1/ingest", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(input),
    signal,
  });
}

type VideoImportRoute = Routes["/v1/ingest/video"]["post"];

export function importVideo(
  input: VideoImportRoute["requestBody"]["content"]["application/json"],
  signal: AbortSignal,
): Promise<VideoImportRoute["responses"][200]["content"]["application/json"]> {
  return request("/v1/ingest/video", {
    method: "POST",
    signal,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(input),
  });
}

export function readIngestResults(jobId: number, after: number, signal: AbortSignal): Promise<IngestResultPage> {
  const query = new URLSearchParams({ after: String(after) });
  return request<IngestResultPage>("/v1/jobs/" + encodeURIComponent(String(jobId)) + "/results?" + query.toString(), { signal });
}

export function readIngestJobs(signal: AbortSignal): Promise<IngestJob[]> {
  return request<IngestJob[]>("/v1/jobs", { signal });
}

export async function changeIngestJob(id: number, action: JobAction, signal: AbortSignal): Promise<void> {
  const path = `/v1/jobs/${encodeURIComponent(String(id))}/${action}`;
  await request<unknown>(path, { method: "POST", signal });
}

export function readAssetOccurrences(
  assetId: string,
  collection: string,
  cursor: OccurrenceCursor | undefined,
  signal: AbortSignal,
): Promise<AssetOccurrencePage> {
  const query = new URLSearchParams({ collection, limit: "10" });
  if (cursor) {
    query.set("offset", String(cursor.offset));
    query.set("generation", String(cursor.generation));
  }
  return request<AssetOccurrencePage>(
    "/v1/assets/" + encodeURIComponent(assetId) + "/occurrences?" + query.toString(),
    { signal },
  );
}

export function assetPreviewUrl(assetId: string, collection: string): string {
  const query = new URLSearchParams({ collection });
  return "/v1/assets/" + encodeURIComponent(assetId) + "/preview?" + query.toString();
}
