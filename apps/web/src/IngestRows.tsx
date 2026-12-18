import { useEffect, useState } from "react";
import { readIngestResults, type IngestJob, type IngestResultPage } from "./api";

const ROW_LABELS: Record<IngestResultPage["rows"][number]["status"], string> = {
  ok: "Completed",
  partial: "Completed with errors",
  error: "Failed",
};

export function IngestRows({ job }: { job: IngestJob }) {
  const [open, setOpen] = useState(false);
  return (
    <details className="ingest-rows" onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>Row results</summary>
      {open && <RowPage jobId={job.id} rowsDone={job.rows_done} />}
    </details>
  );
}

function RowPage({ jobId, rowsDone }: { jobId: number; rowsDone: number }) {
  const [cursors, setCursors] = useState([0]);
  const [page, setPage] = useState<IngestResultPage>();
  const [pending, setPending] = useState(true);
  const [error, setError] = useState<string>();
  const after = cursors.at(-1) ?? 0;

  useEffect(() => {
    const request = new AbortController();
    readIngestResults(jobId, after, request.signal)
      .then((next) => {
        if (!request.signal.aborted) setPage(next);
      })
      .catch((failure: unknown) => {
        if (!request.signal.aborted) {
          setError(failure instanceof Error ? failure.message : "The local index could not load these rows.");
        }
      })
      .finally(() => {
        if (!request.signal.aborted) setPending(false);
      });
    return () => request.abort();
  }, [jobId, after, cursors]);

  function load(nextCursors: number[]) {
    setPage(undefined);
    setError(undefined);
    setPending(true);
    setCursors(nextCursors);
  }

  const last = page?.rows.at(-1)?.line;
  const next = page?.next_after ?? (last !== undefined && last < rowsDone ? last : undefined);
  const refresh = error || (page?.rows.length === 0 && after < rowsDone);
  return (
    <section aria-label="Ingest row results">
      {pending && <p role="status">Loading row results…</p>}
      {error && <p role="alert">{error}</p>}
      {page?.rows.length === 0 && <p>No rows have been recorded on this page.</p>}
      {page && page.rows.length > 0 && (
        <ul aria-label="Manifest rows">
          {page.rows.map((row) => (
            <li key={row.line}>
              <strong>Row {row.line} · {ROW_LABELS[row.status]}</strong>
              {row.counts && (
                <p>
                  {row.counts.indexed} indexed · {row.counts.unchanged} unchanged
                  {" · "}{row.counts.skipped} skipped · {row.counts.failed} failed
                </p>
              )}
            </li>
          ))}
        </ul>
      )}
      {page?.rows.some((row) => row.status !== "ok") && (
        <p>For local error details, run <code>openlens --index PATH jobs results {jobId}</code>.</p>
      )}
      {(cursors.length > 1 || next !== undefined || refresh) && (
        <div className="job-actions query-actions">
          {cursors.length > 1 && (
            <button type="button" disabled={pending} onClick={() => load(cursors.slice(0, -1))}>Previous rows</button>
          )}
          {next !== undefined && (
            <button type="button" disabled={pending} onClick={() => load([...cursors, next])}>Next rows</button>
          )}
          {refresh && (
            <button type="button" disabled={pending} onClick={() => load([...cursors])}>Refresh rows</button>
          )}
        </div>
      )}
    </section>
  );
}
