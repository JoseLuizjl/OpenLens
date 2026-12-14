import { useEffect, useRef, useState, type FormEvent } from "react";
import { createCollection } from "./api";

export function CollectionForm({ onChange }: { onChange: () => void }) {
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string>();
  const [error, setError] = useState<string>();
  const pending = useRef<AbortController | null>(null);

  useEffect(() => () => pending.current?.abort(), []);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (pending.current) return;
    const request = new AbortController();
    pending.current = request;
    setBusy(true);
    setStatus(undefined);
    setError(undefined);

    try {
      const result = await createCollection(name, request.signal);
      if (request.signal.aborted) return;
      if (result.created) setName("");
      setStatus(result.created ? `Created ${result.name}.` : `${result.name} already exists.`);
      onChange();
    } catch (failure: unknown) {
      if (!request.signal.aborted) {
        setError(failure instanceof Error ? failure.message : "The local index could not create the collection.");
      }
    } finally {
      pending.current = null;
      if (!request.signal.aborted) setBusy(false);
    }
  }

  return (
    <form className="collection-form" onSubmit={submit}>
      <label htmlFor="collection-name">Collection name</label>
      <div className="collection-fields">
        <input
          id="collection-name"
          name="collection"
          value={name}
          onChange={(event) => setName(event.target.value)}
          disabled={busy}
          required
          maxLength={64}
          aria-describedby="collection-name-format"
        />
        <button type="submit" disabled={busy}>{busy ? "Creating…" : "Create collection"}</button>
      </div>
      <p id="collection-name-format">Use letters A–Z, digits, hyphens, or underscores.</p>
      {status && <p role="status">{status}</p>}
      {error && <p className="search-error" role="alert">{error}</p>}
    </form>
  );
}
