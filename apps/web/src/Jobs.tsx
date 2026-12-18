import { useEffect, useRef, useState } from "react";
import { IngestRows } from "./IngestRows";
import { ManifestIngestForm } from "./ManifestIngestForm";
import { changeIngestJob, readIngestJobs, type IngestJob, type JobAction } from "./api";

const POLL_INTERVAL_MS = 2000;

const STATE_LABELS: Record<IngestJob["state"], string> = {
  pending: "Queued",
  running: "Running",
  cancelled: "Cancelled",
  interrupted: "Interrupted",
  finished: "Finished",
};

function describeError(error: unknown): string {
  return error instanceof Error ? error.message : "The local index could not read or update the job.";
}

export function Jobs({ collections, collection }: { collections: string[] | undefined; collection: string }) {
  const [revision, setRevision] = useState(0);
  const [jobs, setJobs] = useState<IngestJob[]>();
  const [loadError, setLoadError] = useState<string>();
  const [actionError, setActionError] = useState<string>();
  const [action, setAction] = useState<{ id: number; kind: JobAction }>();
  const actionRequest = useRef<AbortController | null>(null);

  useEffect(() => {
    if (action) return;
    const request = new AbortController();
    let timer: number | undefined;

    function refresh() {
      readIngestJobs(request.signal)
        .then((next) => {
          if (request.signal.aborted) return;
          setJobs(next);
          setLoadError(undefined);
        })
        .catch((error: unknown) => {
          if (!request.signal.aborted) setLoadError(describeError(error));
        })
        .finally(() => {
          if (!request.signal.aborted) timer = window.setTimeout(refresh, POLL_INTERVAL_MS);
        });
    }

    refresh();
    return () => {
      request.abort();
      window.clearTimeout(timer);
    };
  }, [action, revision]);

  useEffect(() => () => actionRequest.current?.abort(), []);

  async function act(id: number, kind: JobAction) {
    if (actionRequest.current) return;
    const request = new AbortController();
    actionRequest.current = request;
    setAction({ id, kind });
    setActionError(undefined);
    try {
      await changeIngestJob(id, kind, request.signal);
    } catch (error: unknown) {
      if (!request.signal.aborted) setActionError(describeError(error));
    } finally {
      actionRequest.current = null;
      if (!request.signal.aborted) setAction(undefined);
    }
  }

  return (
    <section className="jobs" aria-labelledby="jobs-heading">
      <h1 id="jobs-heading">Jobs</h1>
      <ManifestIngestForm collections={collections} initialCollection={collection}
        onAccepted={() => setRevision((value) => value + 1)} />
      {loadError && <p className="search-error" role="alert">{loadError}</p>}
      {actionError && <p className="search-error" role="alert">{actionError}</p>}
      {!jobs && !loadError && <p role="status">Loading ingest jobs…</p>}
      {jobs?.length === 0 && <p>No ingest jobs.</p>}
      {jobs && jobs.length > 0 && (
        <ul className="job-list" aria-label="Manifest ingest jobs">
          {jobs.map((job) => {
            const canCancel = (job.state === "pending" || job.state === "running") && !job.cancel_requested;
            const canResume = job.state === "pending" || job.state === "cancelled" || job.state === "interrupted";
            const startLabel = job.state === "pending" ? "Start" : "Resume";
            const active = action?.id === job.id;

            return (
              <li key={job.id}>
                <article aria-labelledby={`job-${job.id}`}>
                  <div className="job-heading">
                    <h2 id={`job-${job.id}`}>Manifest job {job.id}</h2>
                    <span className="job-state" role="status">
                      {job.state === "running" && job.cancel_requested ? "Cancellation requested" : STATE_LABELS[job.state]}
                    </span>
                  </div>
                  <p>
                    {job.rows_done.toLocaleString()} {job.rows_done === 1 ? "row" : "rows"} processed
                    {" · "}{job.failed_rows.toLocaleString()} with errors
                  </p>
                  <time dateTime={job.updated_at}>Updated {new Date(job.updated_at).toLocaleString()}</time>
                  <IngestRows job={job} />
                  {(canCancel || canResume) && (
                    <div className="query-actions job-actions">
                      {canCancel && (
                        <button type="button" disabled={action !== undefined}
                          aria-label={`Cancel job ${job.id}`} onClick={() => void act(job.id, "cancel")}>
                          {active && action.kind === "cancel" ? "Requesting cancellation…" : "Cancel"}
                        </button>
                      )}
                      {canResume && (
                        <button type="button" disabled={action !== undefined}
                          aria-label={`${startLabel} job ${job.id}`} onClick={() => void act(job.id, "resume")}>
                          {active && action.kind === "resume" ? "Requesting worker…" : startLabel}
                        </button>
                      )}
                    </div>
                  )}
                </article>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
