import { useEffect, useState } from "react";
import { OccurrenceHistory } from "./OccurrenceHistory";
import {
  assetPreviewUrl,
  type CopyCandidate,
  type ExactMatch,
  type MovieSearchResult,
  type MultiSearchResult,
  type RegionalAlignment,
  type RegionalMatch,
  type SearchProgress,
  type SearchResult,
} from "./api";

interface ResultsProps {
  result: SearchResult | MultiSearchResult | MovieSearchResult | undefined;
  busy: boolean;
  progress: SearchProgress | undefined;
  queryPreview: string | undefined;
}

export function Results({ result, busy, progress, queryPreview }: ResultsProps) {
  const [selection, setSelection] = useState<{ result: SearchResult; assetId: string }>();
  const movie = result?.intent === "movie" ? result : undefined;
  const single = result && result.intent !== "movie" && "matches" in result ? result : undefined;
  const grouped = result && "groups" in result ? result : undefined;
  const regionalMatches = single?.regional?.matches ?? [];

  function comparison(assetId: string, alignment?: RegionalAlignment) {
    if (!single || !queryPreview) return null;
    const expanded = selection?.result === single && selection.assetId === assetId;
    return (
      <>
        <button type="button" className="compare-button" aria-expanded={expanded}
          onClick={() => setSelection(expanded ? undefined : { result: single, assetId })}>
          {expanded ? "Close comparison" : "Compare with query"}
        </button>
        {expanded && (
          <ImageComparison
            queryPreview={queryPreview}
            indexedPreview={assetPreviewUrl(assetId, single.collection)}
            alignment={alignment}
          />
        )}
      </>
    );
  }

  return (
    <section className="results" aria-labelledby="results-heading">
      <div className="results-header">
        <h2 id="results-heading">Results</h2>
        {result && <span>{Math.round(result.elapsed_ms).toLocaleString()} ms</span>}
      </div>
      {busy && <p className="result-status" role="status">{progress === "queued" ? "Regional search queued…" : progress === "running" ? "Checking for matching regions…" : "Searching the index…"}</p>}
      {!busy && !result && <p className="result-status">Search results will appear here.</p>}
      {result && (
        <>
          <p className="result-status" role="status">{resultSummary(result)}</p>
          {"degraded_capabilities" in result && result.degraded_capabilities.length > 0 && (
            <ul className="notes">
              {result.degraded_capabilities.map((reason) => <li key={reason}>{capabilityMessage(reason)}</li>)}
            </ul>
          )}
          {grouped && grouped.groups.length > 0 && <GroupHits result={grouped} />}
          {movie && movie.matches.length > 0 && <MovieHits hits={movie.matches} />}
          {movie && movie.related.length > 0 && <MovieHits hits={movie.related} unverified />}
          {single && single.matches.length > 0 && (
            <ul className="result-list" aria-label="Exact matches">
              {single.matches.map((match) => (
                <li key={match.asset_id}>
                  <ExactHit match={match} />
                  <OccurrenceHistory assetId={match.asset_id} collection={single.collection} />
                  {comparison(match.asset_id)}
                </li>
              ))}
            </ul>
          )}
          {single && single.related.length > 0 && (
            <ul className="result-list" aria-label="Copy candidates">
              {single.related.map((candidate) => (
                <li key={candidate.asset_id}>
                  <CopyHit hit={candidate} />
                  <OccurrenceHistory assetId={candidate.asset_id} collection={single.collection} />
                  {comparison(candidate.asset_id)}
                </li>
              ))}
            </ul>
          )}
          {single && regionalMatches.length > 0 && (
            <ul className="result-list" aria-label="Verified regions">
              {regionalMatches.map((match) => (
                <li key={match.asset_id}>
                  <RegionalHit hit={match} />
                  <OccurrenceHistory assetId={match.asset_id} collection={single.collection} />
                  {comparison(match.asset_id, match.alignment)}
                </li>
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}

function capabilityMessage(reason: string) {
  if (reason === "video_fingerprints_missing") return "Re-index older videos to enable similar-frame search.";
  if (reason === "video_fingerprint_scan_limit") return "Reached the frame scan limit. Search a smaller collection for broader coverage.";
  return reason;
}

function resultSummary(result: SearchResult | MultiSearchResult | MovieSearchResult) {
  if (result.intent === "movie") {
    const count = result.matches.length;
    if (result.related.length > 0) {
      return result.related.length + (result.related.length === 1 ? " similar video frame" : " similar video frames");
    }
    if (count === 0) return "No matching video frames in " + result.collection + ".";
    return count + (count === 1 ? " matching video frame" : " matching video frames");
  }
  if ("groups" in result) {
    const count = result.groups.length;
    if (count === 0) return "No grouped matches in " + result.collection + ".";
    return count + (count === 1 ? " grouped match" : " grouped matches");
  }
  if (result.regional) {
    switch (result.regional.status) {
      case "matches": {
        const count = result.regional.matches.length;
        return count + (count === 1 ? " verified region" : " verified regions");
      }
      case "regional_index_missing":
        return "Index regional features in " + result.collection + " to search for matching regions.";
      case "insufficient_detail":
        return "Choose an image with more detail for regional search.";
      case "no_verified_match":
        return "No verified regions in " + result.collection + ".";
    }
  }
  if (result.matches.length > 0 || result.related.length > 0) {
    return result.matches.length + " exact · " + result.related.length + " copy candidates";
  }
  return result.status === "partial"
    ? "Search completed with limited evidence."
    : "No matches in " + result.collection + ".";
}

function MovieHits({ hits, unverified = false }: { hits: MovieSearchResult["matches"]; unverified?: boolean }) {
  return (
    <ul className="result-list" aria-label={unverified ? "Similar video frames" : "Matching video frames"}>
      {hits.map((hit, position) => (
        <li key={hit.video_id + "/" + hit.pts + "/" + position}>
          <article>
            <h3>{hit.title}</h3>
            {(hit.season !== undefined || hit.episode !== undefined || hit.edition) && (
              <p className="video-labels">
                {[
                  hit.season === undefined ? undefined : "Season " + hit.season,
                  hit.episode === undefined ? undefined : "Episode " + hit.episode,
                  hit.edition,
                ].filter(Boolean).join(" · ")}
              </p>
            )}
            <p>{formatVideoTime(hit.timestamp_seconds)} · {unverified ? "Similar frame, unverified" : "Exact decoded frame"}</p>
            <details>
              <summary>Frame timing</summary>
              <dl className="distances">
                <div><dt>Presentation timestamp</dt><dd>{hit.pts}</dd></div>
                <div><dt>Time base</dt><dd>{hit.time_base_numerator}/{hit.time_base_denominator}</dd></div>
                {hit.scores && (
                  <>
                    <div><dt>PDQ distance</dt><dd>{hit.scores.pdq_hamming}</dd></div>
                    <div><dt>pHash distance</dt><dd>{hit.scores.phash_hamming}</dd></div>
                    <div><dt>dHash distance</dt><dd>{hit.scores.dhash_hamming}</dd></div>
                  </>
                )}
              </dl>
            </details>
          </article>
        </li>
      ))}
    </ul>
  );
}

function formatVideoTime(seconds: number) {
  const milliseconds = Math.round(Math.abs(seconds) * 1000);
  const wholeSeconds = Math.floor(milliseconds / 1000);
  const parts = [Math.floor(wholeSeconds / 3600), Math.floor(wholeSeconds / 60) % 60, wholeSeconds % 60];
  const time = parts.map((part) => String(part).padStart(2, "0")).join(":");
  return (seconds < 0 ? "-" : "") + time + "." + String(milliseconds % 1000).padStart(3, "0");
}

function GroupHits({ result }: { result: MultiSearchResult }) {
  return (
    <ul className="result-list" aria-label="Grouped matches">
      {result.groups.map((group) => {
        const first = group.evidence[0];
        const name = first?.kind === "exact"
          ? first.result.occurrences[0]?.display_name
          : first?.result.example_occurrence.display_name;
        return (
          <li key={group.asset_id}>
            <article>
              <h3>{name ?? "Indexed image"}</h3>
              <p>
                {group.evidence.length} of {result.query_count} queries · {group.exact_queries} exact
                {group.verification === "unverified" && " · Unverified group"}
              </p>
              <ul className="query-evidence">
                {group.evidence.map((item) => (
                  <li key={item.query}>
                    <details>
                      <summary>Query {item.query} · Rank {item.rank} · {item.kind === "exact" ? "Exact" : "Copy candidate"}</summary>
                      {item.kind === "exact" ? <ExactHit match={item.result} showName={false} /> : <CopyHit hit={item.result} showName={false} />}
                    </details>
                  </li>
                ))}
              </ul>
              <OccurrenceHistory assetId={group.asset_id} collection={result.collection} />
            </article>
          </li>
        );
      })}
    </ul>
  );
}

interface ImageComparisonProps {
  queryPreview: string;
  indexedPreview: string;
  alignment?: RegionalAlignment;
}

function ImageComparison({ queryPreview, indexedPreview, alignment }: ImageComparisonProps) {
  const [source, setSource] = useState<{ state: "loading" | "unavailable" } | { state: "ready"; url: string }>({
    state: "loading",
  });

  useEffect(() => {
    const request = new AbortController();
    let objectUrl: string | undefined;
    // An image element may reuse decoded pixels even after a no-store response.
    fetch(indexedPreview, { cache: "no-store", signal: request.signal })
      .then((response) => {
        if (!response.ok) throw new Error("The indexed preview could not be loaded.");
        return response.blob();
      })
      .then((blob) => {
        if (request.signal.aborted) return;
        objectUrl = URL.createObjectURL(blob);
        setSource({ state: "ready", url: objectUrl });
      })
      .catch(() => {
        if (!request.signal.aborted) setSource({ state: "unavailable" });
      });
    return () => {
      request.abort();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [indexedPreview]);

  const queryRegion = alignment?.region_in === "query" ? alignment : undefined;
  const indexedRegion = alignment?.region_in === "candidate" ? alignment : undefined;
  return (
    <section className="image-comparison" aria-label="Image comparison">
      <figure>
        <figcaption>{queryRegion ? "Query · verified region" : "Query"}</figcaption>
        <div className="comparison-preview">
          <img src={queryPreview} alt="Image used for this search" />
          {queryRegion && <RegionOverlay alignment={queryRegion} />}
        </div>
      </figure>
      <figure>
        <figcaption>{indexedRegion && source.state === "ready" ? "Indexed image · verified region" : "Indexed image"}</figcaption>
        {source.state === "ready" ? (
          <div className="comparison-preview">
            <img src={source.url} alt="Indexed image preview" onError={() => setSource({ state: "unavailable" })} />
            {indexedRegion && <RegionOverlay alignment={indexedRegion} />}
          </div>
        ) : (
          <p role="status">{source.state === "loading" ? "Loading indexed preview…" : "The indexed preview is unavailable."}</p>
        )}
      </figure>
    </section>
  );
}

function RegionOverlay({ alignment }: { alignment: RegionalAlignment }) {
  const frameRatio = 4 / 3;
  const imageRatio = alignment.image_width / alignment.image_height;
  const points = alignment.polygon.map(([x, y]) =>
    `${100 * x / alignment.image_width}% ${100 * y / alignment.image_height}%`
  );
  return (
    <div className="comparison-overlay" aria-hidden="true">
      <div className="comparison-region" style={{
        width: `${Math.min(100, 100 * imageRatio / frameRatio)}%`,
        height: `${Math.min(100, 100 * frameRatio / imageRatio)}%`,
        clipPath: `polygon(${points.join(", ")})`,
      }} />
    </div>
  );
}

function ExactHit({ match, showName = true }: { match: ExactMatch; showName?: boolean }) {
  const first = match.occurrences[0];
  const exactClass = match.match_type === "exact_bytes" ? "Same file bytes" : "Same decoded pixels";
  return (
    <article>
      {showName && <h3>{first?.display_name ?? "Indexed image"}</h3>}
      <p>{exactClass} · {match.width} × {match.height} px</p>

    </article>
  );
}

function CopyHit({ hit, showName = true }: { hit: CopyCandidate; showName?: boolean }) {
  return (
    <article>
      {showName && <h3>{hit.example_occurrence.display_name ?? "Indexed image"}</h3>}
      <p>Unverified copy candidate</p>
      <dl className="distances" aria-label="Hamming distances">
        <div><dt>PDQ</dt><dd>{hit.scores.pdq_hamming} / 256</dd></div>
        <div><dt>pHash</dt><dd>{hit.scores.phash_hamming} / 64</dd></div>
        <div><dt>dHash</dt><dd>{hit.scores.dhash_hamming} / 64</dd></div>
      </dl>
    </article>
  );
}

function RegionalHit({ hit }: { hit: RegionalMatch }) {
  return (
    <article>
      <h3>{hit.display_name ?? "Indexed image"}</h3>
      <p>Verified region in the {hit.alignment.region_in === "query" ? "query" : "indexed image"}</p>
      <p>{hit.alignment.inliers} aligned keypoints · {hit.alignment.reprojection_rmse_px.toFixed(2)} px reprojection error</p>
    </article>
  );
}
