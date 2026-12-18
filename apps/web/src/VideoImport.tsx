import { useEffect, useRef, useState, type FormEvent } from "react";
import { importVideo } from "./api";

interface VideoImportProps {
  collections: string[];
  initialCollection: string;
  available: boolean;
  onIndexed: () => void;
  onSearch: (collection: string) => void;
}

export function VideoImport({ collections, initialCollection, available, onIndexed, onSearch }: VideoImportProps) {
  const [path, setPath] = useState("");
  const [title, setTitle] = useState("");
  const [season, setSeason] = useState("");
  const [episode, setEpisode] = useState("");
  const [edition, setEdition] = useState("");
  const [preferredCollection, setPreferredCollection] = useState(initialCollection);
  const [everyFrame, setEveryFrame] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ collection: string; frames: number; changed: boolean }>();
  const [error, setError] = useState<string>();
  const pending = useRef<AbortController | null>(null);
  const collection = collections.includes(preferredCollection) ? preferredCollection : collections[0] ?? "";
  const localPath = path.trim().replace(/^"(.*)"$/, "$1");

  useEffect(() => () => pending.current?.abort(), []);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (pending.current || !localPath || !collection || !available) return;
    const request = new AbortController();
    pending.current = request;
    setBusy(true);
    setResult(undefined);
    setError(undefined);
    try {
      const imported = await importVideo({
        path: localPath, collection, title: title.trim() || undefined,
        season: season === "" ? undefined : Number(season),
        episode: episode === "" ? undefined : Number(episode),
        edition: edition.trim() || undefined,
        frame_interval_seconds: everyFrame ? 0 : 1,
      }, request.signal);
      if (request.signal.aborted) return;
      setResult({ collection, frames: imported.frame_count, changed: imported.changed });
      setPath("");
      setTitle("");
      setSeason("");
      setEpisode("");
      setEdition("");
      onIndexed();
    } catch (failure: unknown) {
      if (!request.signal.aborted) {
        setError(failure instanceof Error ? failure.message : "The local index could not import this video.");
      }
    } finally {
      pending.current = null;
      if (!request.signal.aborted) setBusy(false);
    }
  }

  return (
    <details className="video-import">
      <summary>Import a video reference</summary>
      {available ? (
        <form onSubmit={submit} aria-label="Import video" aria-busy={busy}>
          <label className="select-field">
            Video path
            <input type="text" value={path} required disabled={busy} autoComplete="off" spellCheck={false}
              aria-describedby="video-path-help" onChange={event => setPath(event.target.value)} />
          </label>
          <p id="video-path-help">Paste the full path to a local MP4, MKV, or WebM file.</p>
          <label className="select-field">
            Video title (optional)
            <input type="text" value={title} maxLength={512} disabled={busy}
              onChange={event => setTitle(event.target.value)} />
          </label>
          <label className="select-field">
            Video collection
            <select value={collection} disabled={busy || !collection} onChange={event => setPreferredCollection(event.target.value)}>
              {collections.map(name => <option key={name} value={name}>{name}</option>)}
            </select>
          </label>
          <label className="manifest-recursive">
            <input type="checkbox" checked={everyFrame} disabled={busy} onChange={event => setEveryFrame(event.target.checked)} />
            Index every frame
          </label>
          <details className="video-label-fields">
            <summary>Season, episode and edition</summary>
            <label className="select-field">
              Season
              <input type="number" min={0} max={4294967295} value={season} disabled={busy}
                onChange={event => setSeason(event.target.value)} />
            </label>
            <label className="select-field">
              Episode
              <input type="number" min={1} max={4294967295} value={episode} disabled={busy}
                onChange={event => setEpisode(event.target.value)} />
            </label>
            <label className="select-field">
              Edition
              <input type="text" value={edition} maxLength={128} disabled={busy}
                onChange={event => setEdition(event.target.value)} />
            </label>
          </details>
          <button className="primary" type="submit" disabled={busy || !localPath || !collection}>Import video</button>
          {busy && <p role="status">Indexing video frames…</p>}
          {result && (
            <>
              <p role="status">{result.changed ? "Indexed " : "Already indexed "}{result.frames.toLocaleString()} frames in {result.collection}.</p>
              <button type="button" onClick={() => onSearch(result.collection)}>Search this collection</button>
            </>
          )}
          {error && <p className="search-error" role="alert">{error}</p>}
        </form>
      ) : <p>Start OpenLens with FFmpeg and FFprobe available to import videos.</p>}
    </details>
  );
}
