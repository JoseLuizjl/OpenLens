import type { CopyCandidate, ExactMatch, SearchResult } from "./api";

export function Results({ result, busy }: { result: SearchResult | undefined; busy: boolean }) {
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
              {result.matches.map((match) => <li key={match.asset_id}><ExactHit match={match} /></li>)}
            </ul>
          )}
          {result.related.length > 0 && (
            <ul className="result-list" aria-label="Copy candidates">
              {result.related.map((candidate) => <li key={candidate.asset_id}><CopyHit hit={candidate} /></li>)}
            </ul>
          )}
        </>
      )}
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
