import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { readIndex, searchImage } from "./api";
import type { IndexDetails, Intent, SearchResult } from "./api";
import { CropEditor } from "./CropEditor";
import { Results } from "./Results";

const FILE_TYPES = "image/jpeg,image/png,image/webp,image/gif";
const DEFAULT_UPLOAD_LIMIT = 32 * 1024 * 1024;
const INTENT_LABELS: Record<Intent, string> = {
  exact: "Exact match",
  copy: "Find copies",
  partial: "Find matching regions",
};

function describeError(error: unknown): string {
  return error instanceof Error ? error.message : "The local index could not complete this request.";
}

export function App() {
  const [view, setView] = useState<"search" | "collections">("search");
  const [reload, setReload] = useState(0);
  const [index, setIndex] = useState<IndexDetails>();
  const [indexError, setIndexError] = useState<string>();
  const [collection, setCollection] = useState("default");

  useEffect(() => {
    const request = new AbortController();
    readIndex(request.signal).then((details) => {
      if (!request.signal.aborted) {
        setIndex(details);
        setIndexError(undefined);
      }
    }).catch((error: unknown) => {
      if (!request.signal.aborted) setIndexError(describeError(error));
    });
    return () => request.abort();
  }, [reload]);

  return (
    <div className="shell">
      <header className="header">
        <button className="wordmark" onClick={() => setView("search")}>OpenLens</button>
        <nav aria-label="Workspace">
          <button aria-current={view === "search" ? "page" : undefined} onClick={() => setView("search")}>Search</button>
          <button aria-current={view === "collections" ? "page" : undefined} onClick={() => setView("collections")}>Collections</button>
        </nav>
        <span className="index-status" role="status" data-ready={index !== undefined && indexError === undefined}>
          {indexError ? "Index unavailable" : index ? "Local index ready" : "Connecting"}
        </span>
      </header>

      <main>
        {indexError && (
          <div role="alert" className="notice">
            <span>{indexError}</span>
            <button onClick={() => { setIndexError(undefined); setReload((value) => value + 1); }}>Retry connection</button>
          </div>
        )}
        <div hidden={view !== "search"}>
          <SearchWorkspace
            active={view === "search"}
            index={index}
            collection={collection}
            chooseCollection={setCollection}
          />
        </div>
        {view === "collections" && (
          <section className="collections" aria-labelledby="collections-heading">
            <h1 id="collections-heading">Collections</h1>
            {index ? (
              <>
                <dl className="index-counts">
                  <div><dt>Indexed images</dt><dd>{index.stats.assets.toLocaleString()}</dd></div>
                  <div><dt>Occurrences</dt><dd>{index.stats.occurrences.toLocaleString()}</dd></div>
                  <div><dt>Generation</dt><dd>{index.stats.generation.toLocaleString()}</dd></div>
                </dl>
                <ul className="collection-list">
                  {index.collections.map((name) => (
                    <li key={name}>
                      <span>{name}</span>
                      <button onClick={() => { setCollection(name); setView("search"); }}>Search collection</button>
                    </li>
                  ))}
                </ul>
              </>
            ) : (
              <p>{indexError ? "Collection information is unavailable." : "Loading collections…"}</p>
            )}
          </section>
        )}
      </main>
    </div>
  );
}

function SearchWorkspace({ active, index, collection, chooseCollection }: {
  active: boolean;
  index: IndexDetails | undefined;
  collection: string;
  chooseCollection: (collection: string) => void;
}) {
  const [file, setFile] = useState<File>();
  const [crop, setCrop] = useState<File>();
  const [editingCrop, setEditingCrop] = useState(false);
  const [preview, setPreview] = useState<string>();
  const [dragging, setDragging] = useState(false);
  const [intent, setIntent] = useState<Intent>("exact");
  const [limit, setLimit] = useState(20);
  const [result, setResult] = useState<SearchResult>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const pending = useRef<AbortController | null>(null);
  const maxSize = index?.capabilities.max_upload_bytes ?? DEFAULT_UPLOAD_LIMIT;
  const queryFile = crop ?? file;
  const resultMatchesQuery = result !== undefined && result.collection === collection && result.intent === intent;

  const cancel = useCallback(() => {
    pending.current?.abort();
    pending.current = null;
    setBusy(false);
  }, []);

  const clearResult = useCallback(() => {
    cancel();
    setResult(undefined);
    setError(undefined);
  }, [cancel]);

  const accept = useCallback((next: File | undefined) => {
    if (!next) return;
    if (next.size === 0 || next.size > maxSize) {
      setError("Choose a non-empty image up to " + Math.floor(maxSize / 1048576) + " MiB.");
      return;
    }
    if (next.type && !FILE_TYPES.split(",").includes(next.type)) {
      setError("Choose a JPEG, PNG, WebP or GIF image.");
      return;
    }
    clearResult();
    setFile(next);
    setCrop(undefined);
    setEditingCrop(false);
  }, [clearResult, maxSize]);

  useEffect(() => {
    if (!queryFile) return;
    const url = URL.createObjectURL(queryFile);
    setPreview(url);
    return () => URL.revokeObjectURL(url);
  }, [queryFile]);

  useEffect(() => {
    if (!active) return;
    const paste = (event: ClipboardEvent) => {
      const image = Array.from(event.clipboardData?.files ?? []).find((entry) => entry.type.startsWith("image/"));
      if (image) {
        event.preventDefault();
        accept(image);
      }
    };
    window.addEventListener("paste", paste);
    return () => window.removeEventListener("paste", paste);
  }, [accept, active]);

  useEffect(() => () => pending.current?.abort(), []);

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!queryFile || pending.current || editingCrop) return;
    const request = new AbortController();
    pending.current = request;
    setBusy(true);
    setError(undefined);
    setResult(undefined);
    searchImage(queryFile, intent, collection, limit, request.signal).then((response) => {
      if (pending.current === request) setResult(response);
    }).catch((failure: unknown) => {
      if (pending.current === request) setError(describeError(failure));
    }).finally(() => {
      if (pending.current === request) {
        pending.current = null;
        setBusy(false);
      }
    });
  }

  return (
    <>
      <h1>Image search</h1>
      <div className="workspace">
        <section className="query" aria-labelledby="query-heading">
          <h2 id="query-heading">Query image</h2>
          <form onSubmit={submit}>
            <div
              className="drop-area"
              data-dragging={dragging}
              onDragEnter={(event) => { event.preventDefault(); setDragging(true); }}
              onDragOver={(event) => event.preventDefault()}
              onDragLeave={(event) => {
                if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDragging(false);
              }}
              onDrop={(event) => {
                event.preventDefault();
                setDragging(false);
                accept(event.dataTransfer.files.item(0) ?? undefined);
              }}
            >
              <input
                className="sr-only"
                ref={picker}
                type="file"
                tabIndex={-1}
                aria-label="Query image file"
                accept={FILE_TYPES}
                onChange={(event) => {
                  accept(event.currentTarget.files?.item(0) ?? undefined);
                  event.currentTarget.value = "";
                }}
              />
              {file ? (
                <>
                  {preview && <img className="query-preview" src={preview} alt="Query image preview" />}
                  <span className="filename" title={file.name}>{file.name}</span>
                  {crop && <span className="crop-status" role="status">Crop applied</span>}
                </>
              ) : (
                <p>Drop an image here or paste from the clipboard.</p>
              )}
              <button type="button" onClick={() => picker.current?.click()}>{file ? "Replace image" : "Choose image"}</button>
            </div>
            {file && (editingCrop ? (
              <CropEditor
                file={file}
                maxSize={maxSize}
                onApply={(cropped) => { clearResult(); setCrop(cropped); setEditingCrop(false); }}
                onCancel={() => setEditingCrop(false)}
              />
            ) : (
              <div className="query-actions">
                <button type="button" onClick={() => { cancel(); setEditingCrop(true); }}>Crop image</button>
                {crop && <button type="button" onClick={() => { clearResult(); setCrop(undefined); }}>Restore original</button>}
              </div>
            ))}

            <fieldset className="intent">
              <legend>Match type</legend>
              <div>
                {(index?.capabilities.intents ?? ["exact", "copy"] as const).map((choice) => (
                  <label key={choice}>
                    <input
                      type="radio"
                      name="intent"
                      value={choice}
                      checked={intent === choice}
                      onChange={() => { clearResult(); setIntent(choice); }}
                    />
                    <span>{INTENT_LABELS[choice]}</span>
                  </label>
                ))}
              </div>
            </fieldset>
            <label className="select-field">
              Collection
              <select value={collection} onChange={(event) => { clearResult(); chooseCollection(event.currentTarget.value); }}>
                {(index?.collections ?? ["default"]).map((name) => <option key={name}>{name}</option>)}
              </select>
            </label>
            <label className="select-field">
              Result limit
              <select value={limit} onChange={(event) => { clearResult(); setLimit(Number(event.currentTarget.value)); }}>
                {[10, 20, 50, 100].map((count) => <option key={count}>{count}</option>)}
              </select>
            </label>
            {error && <p className="search-error" role="alert">{error}</p>}
            <div className="query-actions">
              <button type="submit" className="primary" disabled={!queryFile || busy || editingCrop}>Search images</button>
              {busy && <button type="button" onClick={cancel}>Cancel</button>}
            </div>
          </form>
        </section>
        <Results result={resultMatchesQuery ? result : undefined} busy={busy} queryPreview={preview} />
      </div>
    </>
  );
}
