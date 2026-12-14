import { useEffect, useRef, useState, type FormEvent } from "react";
import { submitIngestManifest } from "./api";

interface ManifestIngestFormProps {
  collections: string[] | undefined;
  initialCollection: string;
  onAccepted: () => void;
}

export function ManifestIngestForm({ collections, initialCollection, onAccepted }: ManifestIngestFormProps) {
  const [manifest, setManifest] = useState("");
  const [preferredCollection, setPreferredCollection] = useState(initialCollection);
  const [recursive, setRecursive] = useState(false);
  const [busy, setBusy] = useState(false);
  const [jobId, setJobId] = useState<number>();
  const [error, setError] = useState<string>();
  const pending = useRef<AbortController | null>(null);
  const collection = collections?.includes(preferredCollection) ? preferredCollection : collections?.[0] ?? "";

  useEffect(() => () => pending.current?.abort(), []);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (pending.current || !collection) return;
    const request = new AbortController();
    pending.current = request;
    setBusy(true);
    setJobId(undefined);
    setError(undefined);

    try {
      const job = await submitIngestManifest({ manifest, collection, recursive }, request.signal);
      if (request.signal.aborted) return;
      setManifest("");
      setJobId(job.id);
      onAccepted();
    } catch (failure: unknown) {
      if (!request.signal.aborted) {
        setError(failure instanceof Error ? failure.message : "The local index could not start the manifest job.");
      }
    } finally {
      pending.current = null;
      if (!request.signal.aborted) setBusy(false);
    }
  }

  return (
    <form className="manifest-form" aria-labelledby="manifest-heading" onSubmit={submit}>
      <h2 id="manifest-heading">Ingest a manifest</h2>
      <label htmlFor="manifest-path">Manifest path</label>
      <input id="manifest-path" name="manifest" type="text" value={manifest} required disabled={busy}
        aria-describedby="manifest-path-help" autoComplete="off" spellCheck={false}
        onChange={(event) => setManifest(event.target.value)} />
      <p id="manifest-path-help">Enter the absolute path to a local JSONL manifest.</p>
      <label htmlFor="manifest-collection">Target collection</label>
      <select id="manifest-collection" value={collection} disabled={busy || !collection}
        onChange={(event) => setPreferredCollection(event.target.value)}>
        {!collection && <option value="">No collections available</option>}
        {collections?.map((name) => <option key={name} value={name}>{name}</option>)}
      </select>
      <label className="manifest-recursive">
        <input type="checkbox" checked={recursive} disabled={busy}
          onChange={(event) => setRecursive(event.target.checked)} />
        Include subdirectories
      </label>
      <button type="submit" disabled={busy || !collection}>{busy ? "Submitting…" : "Start ingest"}</button>
      {jobId !== undefined && <p role="status">Submitted manifest job {jobId}.</p>}
      {error && <p className="search-error" role="alert">{error}</p>}
    </form>
  );
}
