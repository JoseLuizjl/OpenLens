import { useEffect, useState } from "react";
import { readCollectionStats, type CollectionStats } from "./api";

export function CollectionContents({ name }: { name: string }) {
  const [open, setOpen] = useState(false);
  return (
    <details className="collection-contents" onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary aria-label={name + " counts"}>{name}</summary>
      {open && <Counts name={name} />}
    </details>
  );
}

function Counts({ name }: { name: string }) {
  const [reload, setReload] = useState(0);
  const [stats, setStats] = useState<CollectionStats>();
  const [error, setError] = useState<string>();
  const [pending, setPending] = useState(true);

  useEffect(() => {
    const request = new AbortController();
    readCollectionStats(name, request.signal)
      .then((result) => {
        if (!request.signal.aborted) setStats(result);
      })
      .catch((failure: unknown) => {
        if (!request.signal.aborted) {
          setError(failure instanceof Error ? failure.message : "Collection counts are unavailable.");
        }
      })
      .finally(() => {
        if (!request.signal.aborted) setPending(false);
      });
    return () => request.abort();
  }, [name, reload]);

  function refresh() {
    setPending(true);
    setError(undefined);
    setReload((previous) => previous + 1);
  }

  return (
    <section aria-label={name + " indexed contents"}>
      {pending && <p role="status">Loading collection counts…</p>}
      {error && <p role="alert">{error}</p>}
      {stats && !error && (
        <dl className="index-counts">
          <div><dt>Images</dt><dd>{stats.images.toLocaleString()}</dd></div>
          <div><dt>File occurrences</dt><dd>{stats.occurrences.toLocaleString()}</dd></div>
          <div><dt>Videos</dt><dd>{stats.videos.toLocaleString()}</dd></div>
          <div><dt>Sampled frames</dt><dd>{stats.video_frames.toLocaleString()}</dd></div>
        </dl>
      )}
      <button type="button" onClick={refresh} disabled={pending}>Refresh counts</button>
    </section>
  );
}
