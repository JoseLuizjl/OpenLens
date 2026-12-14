import { useEffect, useState } from "react";
import { readAssetOccurrences, type AssetOccurrencePage, type OccurrenceCursor } from "./api";

interface OccurrenceHistoryProps {
  assetId: string;
  collection: string;
  count?: number;
}

export function OccurrenceHistory({ assetId, collection, count }: OccurrenceHistoryProps) {
  const [open, setOpen] = useState(false);
  const label = count === undefined ? "Occurrence history" : "Occurrence history (" + count + ")";
  return (
    <details className="occurrence-history" onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>{label}</summary>
      {open && <Observations key={collection + "/" + assetId} assetId={assetId} collection={collection} />}
    </details>
  );
}

function Observations({ assetId, collection }: Omit<OccurrenceHistoryProps, "count">) {
  const [query, setQuery] = useState<{ cursor?: OccurrenceCursor }>({});
  const [page, setPage] = useState<AssetOccurrencePage>();
  const [pending, setPending] = useState(true);
  const [error, setError] = useState<string>();

  useEffect(() => {
    const request = new AbortController();
    readAssetOccurrences(assetId, collection, query.cursor, request.signal)
      .then((next) => {
        if (request.signal.aborted) return;
        setPage((previous) => query.cursor && previous
          ? { ...next, occurrences: [...previous.occurrences, ...next.occurrences] }
          : next);
      })
      .catch((failure: unknown) => {
        if (!request.signal.aborted) {
          setError(failure instanceof Error ? failure.message : "The index could not load these observations.");
        }
      })
      .finally(() => {
        if (!request.signal.aborted) setPending(false);
      });
    return () => request.abort();
  }, [assetId, collection, query]);

  function load(cursor?: OccurrenceCursor) {
    setPending(true);
    setError(undefined);
    if (!cursor) setPage(undefined);
    setQuery({ cursor });
  }

  const offset = page?.next_offset;
  return (
    <section aria-label="Indexed observations" className="observations">
      {pending && <p role="status">Loading observations…</p>}
      {error && <p role="alert">{error}</p>}
      {page && (
        <>
          {!pending && (
            <p role="status">
              {page.occurrence_count === 0
                ? "No indexed observations."
                : "Showing " + page.occurrences.length + " of " + page.occurrence_count + " observations."}
            </p>
          )}
          {page.occurrences.length > 0 && (
            <ul className="occurrences" aria-label="Occurrences">
              {page.occurrences.map((occurrence, position) => (
                <li key={position}>
                  <span>{occurrence.display_name ?? "Indexed image"}</span>
                  <time dateTime={occurrence.observed_at}>{occurrence.observed_at}</time>
                </li>
              ))}
            </ul>
          )}
        </>
      )}
      {error && <button type="button" onClick={() => load()}>Reload occurrence history</button>}
      {page && offset !== null && offset !== undefined && !error && (
        <button type="button" disabled={pending} onClick={() => load({ offset, generation: page.generation })}>
          Load more observations
        </button>
      )}
    </section>
  );
}
