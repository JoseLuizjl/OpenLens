import type { components, paths } from "./api.generated";

export type Intent = components["schemas"]["Intent"];
export type IngestJob = components["schemas"]["IngestJob"];
export type JobAction = "cancel" | "resume";
export type SearchResult = components["schemas"]["SearchResult"];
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

type Routes = paths;
type Collections = Routes["/v1/collections"]["get"]["responses"][200]["content"]["application/json"];
type CollectionInput = Routes["/v1/collections"]["post"]["requestBody"]["content"]["application/json"];
type CollectionCreation = components["schemas"]["CollectionCreation"];
type Capabilities = Routes["/v1/capabilities"]["get"]["responses"][200]["content"]["application/json"];
type IndexStats = Routes["/v1/index/stats"]["get"]["responses"][200]["content"]["application/json"];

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
): Promise<SearchResult> {
  const body = new FormData();
  body.set("image", image);
  const query = new URLSearchParams({ intent, collection, limit: String(limit) });
  return request<SearchResult>("/v1/search?" + query.toString(), { method: "POST", body, signal });
}

export function searchImages(
  images: File[],
  intent: Exclude<Intent, "partial">,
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
