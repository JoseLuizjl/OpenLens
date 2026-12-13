import { useEffect, useState } from "react";
import { assetPreviewUrl, type CopyCandidate, type ExactMatch, type SearchResult } from "./api";

interface ResultsProps {
  result: SearchResult | undefined;
  busy: boolean;
  queryPreview: string | undefined;
}

export function Results({ result, busy, queryPreview }: ResultsProps) {
  const [selection, setSelection] = useState<{ result: SearchResult; assetId: string }>();

  function comparison(assetId: string) {
    if (!result || !queryPreview) return null;
    const expanded = selection?.result === result && selection.assetId === assetId;
    return (
      <>
        <button type="button" className="compare-button" aria-expanded={expanded}
          onClick={() => setSelection(expanded ? undefined : { result, assetId })}>
          {expanded ? "Close comparison" : "Compare with query"}
        </button>
        {expanded && (
          <ImageComparison queryPreview={queryPreview} indexedPreview={assetPreviewUrl(assetId, result.collection)} />
        )}
      </>
    );
  }

  return (
    <section className="results" aria-labelledby="results-heading" aria-busy={busy}>
      <div className="results-header">
        <h2 id="results-heading">Results</h2>
        {result && <span>{Math.round(result.elapsed_ms).toLocaleString()} ms</span>}
      </div>
      {busy && <p className="result-status" role="status">Searching the index…</p>}
      {!busy && !result && <p className="result-status">Search results will appear here.</p>}
      {result && (
        <>
          <p className="result-status" role="status">
            {result.matches.length === 0 && result.related.length === 0
              ? result.status === "partial" ? "Search completed with limited evidence." : "No matches in " + result.collection + "."
              : result.matches.length + " exact · " + result.related.length + " copy candidates"}
          </p>
          {result.degraded_capabilities.length > 0 && (
            <ul className="notes">
              {result.degraded_capabilities.map((reason) => <li key={reason}>{reason}</li>)}
            </ul>
          )}
          {result.matches.length > 0 && (
            <ul className="result-list" aria-label="Exact matches">
              {result.matches.map((match) => (
                <li key={match.asset_id}><ExactHit match={match} />{comparison(match.asset_id)}</li>
              ))}
            </ul>
          )}
          {result.related.length > 0 && (
            <ul className="result-list" aria-label="Copy candidates">
              {result.related.map((candidate) => (
                <li key={candidate.asset_id}><CopyHit hit={candidate} />{comparison(candidate.asset_id)}</li>
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}

function ImageComparison({ queryPreview, indexedPreview }: { queryPreview: string; indexedPreview: string }) {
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

  return (
    <section className="image-comparison" aria-label="Image comparison">
      <figure>
        <figcaption>Query</figcaption>
        <img src={queryPreview} alt="Image used for this search" />
      </figure>
      <figure>
        <figcaption>Indexed image</figcaption>
        {source.state === "ready" ? (
          <img src={source.url} alt="Indexed image preview" onError={() => setSource({ state: "unavailable" })} />
        ) : (
          <p role="status">{source.state === "loading" ? "Loading indexed preview…" : "The indexed preview is unavailable."}</p>
        )}
      </figure>
    </section>
  );
}

function ExactHit({ match }: { match: ExactMatch }) {
  const first = match.occurrences[0];
  const exactClass = match.match_type === "exact_bytes" ? "Same file bytes" : "Same decoded pixels";
  return (
    <article>
      <h3>{first?.display_name ?? "Indexed image"}</h3>
      <p>{exactClass} · {match.width} × {match.height} px</p>
      <details>
        <summary>{match.occurrence_count} {match.occurrence_count === 1 ? "occurrence" : "occurrences"}</summary>
        <ul className="occurrences">
          {match.occurrences.map((occurrence, position) => (
            <li key={position}>
              <span>{occurrence.display_name ?? "Indexed image"}</span>
              <time dateTime={occurrence.observed_at}>{occurrence.observed_at}</time>
            </li>
          ))}
        </ul>
      </details>
    </article>
  );
}

function CopyHit({ hit }: { hit: CopyCandidate }) {
  return (
    <article>
      <h3>{hit.example_occurrence.display_name ?? "Indexed image"}</h3>
      <p>Unverified copy candidate</p>
      <dl className="distances" aria-label="Hamming distances">
        <div><dt>PDQ</dt><dd>{hit.scores.pdq_hamming} / 256</dd></div>
        <div><dt>pHash</dt><dd>{hit.scores.phash_hamming} / 64</dd></div>
        <div><dt>dHash</dt><dd>{hit.scores.dhash_hamming} / 64</dd></div>
      </dl>
    </article>
  );
}
