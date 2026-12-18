import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { readIndex, searchImage, searchImages, searchRegions } from "./api";
import type { IndexDetails, Intent, MovieSearchResult, MultiSearchResult, QueryCombination, SearchProgress, SearchResult } from "./api";
import { CollectionContents } from "./CollectionContents";
import { CollectionForm } from "./CollectionForm";
import { CropEditor } from "./CropEditor";
import { Results } from "./Results";
import { Jobs } from "./Jobs";
import { Models } from "./Models";
import { VideoImport } from "./VideoImport";

const FILE_TYPES = "image/jpeg,image/png,image/webp,image/gif";
const DEFAULT_UPLOAD_LIMIT = 32 * 1024 * 1024;
const INTENT_LABELS: Record<Intent, string> = {
  exact: "Exact match",
  copy: "Find copies",
  partial: "Find matching regions",
  movie: "Find video frame",
};

function supportsCombination(intent: Intent): intent is MultiSearchResult["intent"] {
  return intent === "exact" || intent === "copy";
}

function describeError(error: unknown): string {
  return error instanceof Error ? error.message : "The local index could not complete this request.";
}

export function App() {
  const [view, setView] = useState<"search" | "collections" | "jobs" | "models">("search");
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
      <a className="skip-link" href="#workspace-main">Skip to workspace</a>
      <header className="header">
        <button className="wordmark" onClick={() => setView("search")}>
          <span className="wordmark-icon" aria-hidden="true" />
          OpenLens
        </button>
        <nav aria-label="Workspace">
          <button aria-current={view === "search" ? "page" : undefined} onClick={() => setView("search")}>Search</button>
          <button aria-current={view === "collections" ? "page" : undefined} onClick={() => setView("collections")}>Collections</button>
          <button aria-current={view === "jobs" ? "page" : undefined} onClick={() => setView("jobs")}>Jobs</button>
          <button aria-current={view === "models" ? "page" : undefined} onClick={() => setView("models")}>Models</button>
        </nav>
        <div className="rail-status">
          <span className="index-status" role="status" data-ready={index !== undefined && indexError === undefined}>
            {indexError ? "Index unavailable" : index ? "Local index ready" : "Connecting"}
          </span>
        </div>
      </header>

      <main id="workspace-main" tabIndex={-1}>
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
                <CollectionForm onChange={() => setReload((value) => value + 1)} />
                <VideoImport
                  collections={index.collections}
                  initialCollection={collection}
                  available={index.capabilities.video_ingest}
                  onIndexed={() => setReload((value) => value + 1)}
                  onSearch={(name) => {
                    setCollection(name);
                    setView("search");
                  }}
                />
                <ul className="collection-list">
                  {index.collections.map((name) => (
                    <li key={name}>
                      <CollectionContents name={name} />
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
        {view === "jobs" && <Jobs collections={index?.collections} collection={collection} />}
        {view === "models" && <Models />}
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
  const [files, setFiles] = useState<File[]>([]);
  const [combination, setCombination] = useState<QueryCombination>("union");
  const [crop, setCrop] = useState<File>();
  const [editingCrop, setEditingCrop] = useState(false);
  const [preview, setPreview] = useState<string>();
  const [dragging, setDragging] = useState(false);
  const [intent, setIntent] = useState<Intent>("exact");
  const [limit, setLimit] = useState(20);
  const [result, setResult] = useState<SearchResult | MultiSearchResult | MovieSearchResult>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<SearchProgress>();
  const picker = useRef<HTMLInputElement>(null);
  const addPicker = useRef<HTMLInputElement>(null);
  const pending = useRef<AbortController | null>(null);
  const maxSize = index?.capabilities.max_upload_bytes ?? DEFAULT_UPLOAD_LIMIT;
  const maxImages = index?.capabilities.max_query_images ?? 1;
  const file = files[0];
  const multiple = files.length > 1;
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

  const updateFiles = useCallback((next: File[]) => {
    clearResult();
    setFiles(next);
    setCrop(undefined);
    setEditingCrop(false);
    if (next.length > 1 && !supportsCombination(intent)) setIntent("exact");
  }, [clearResult, intent]);

  const accept = useCallback((next: File[]) => {
    if (next.length === 0) return;
    if (next.length > maxImages) {
      setError(`Choose up to ${maxImages} query images.`);
      return;
    }
    if (next.some((image) => image.size === 0) || next.reduce((bytes, image) => bytes + image.size, 0) > maxSize) {
      setError(`Choose non-empty images totaling at most ${Math.floor(maxSize / 1048576)} MiB.`);
      return;
    }
    if (next.some((image) => image.type && !FILE_TYPES.split(",").includes(image.type))) {
      setError("Choose JPEG, PNG, WebP or GIF images.");
      return;
    }
    updateFiles(next);
  }, [maxImages, maxSize, updateFiles]);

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
        accept([image]);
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
    setProgress(undefined);
    setError(undefined);
    setResult(undefined);
    const search = multiple
      ? searchImages(files, supportsCombination(intent) ? intent : "exact", collection, limit, combination, request.signal)
      : intent === "partial"
        ? searchRegions(queryFile, collection, limit, request.signal, setProgress)
        : searchImage(queryFile, intent, collection, limit, request.signal);
    search.then((response) => {
      if (pending.current !== request) return;
      setResult(response);
      if (window.matchMedia("(max-width: 580px)").matches) {
        document.getElementById("results-heading")?.scrollIntoView({ block: "start" });
      }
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
      <div className="workspace-title">
        <h1>Image search</h1>
        {index && <p>{index.stats.assets.toLocaleString()} indexed {index.stats.assets === 1 ? "image" : "images"}</p>}
      </div>
      <div className="workspace">
        <section className="query" aria-labelledby="query-heading">
          <h2 id="query-heading">{multiple ? "Query images" : "Query image"}</h2>
          <form onSubmit={submit}>
            <div
              className="drop-area"
              data-multiple={multiple}
              data-dragging={dragging}
              onDragEnter={(event) => { event.preventDefault(); setDragging(true); }}
              onDragOver={(event) => event.preventDefault()}
              onDragLeave={(event) => {
                if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDragging(false);
              }}
              onDrop={(event) => {
                event.preventDefault();
                setDragging(false);
                accept(Array.from(event.dataTransfer.files));
              }}
            >
              <input
                className="sr-only"
                ref={picker}
                type="file"
                tabIndex={-1}
                aria-label="Query image file"
                accept={FILE_TYPES}
                multiple={maxImages > 1}
                onChange={(event) => {
                  accept(Array.from(event.currentTarget.files ?? []));
                  event.currentTarget.value = "";
                }}
              />
              {file ? (
                <>
                  {!multiple && preview && <img className="query-preview" src={preview} alt="Query image preview" />}
                  {!multiple && <span className="filename" title={file.name}>{file.name}</span>}
                  {crop && <span className="crop-status" role="status">Crop applied</span>}
                </>
              ) : (
                <p>Drop images here or paste an image from the clipboard.</p>
              )}
              <div className="query-actions">
                <button type="button" onClick={() => picker.current?.click()}>
                  {multiple ? "Replace images" : file ? "Replace image" : "Choose image"}
                </button>
                {file && files.length < maxImages && (
                  <>
                    <input
                      className="sr-only"
                      ref={addPicker}
                      type="file"
                      tabIndex={-1}
                      aria-label="Additional query images"
                      accept={FILE_TYPES}
                      multiple
                      onChange={(event) => {
                        const added = Array.from(event.currentTarget.files ?? []);
                        if (added.length > 0) accept([...files, ...added]);
                        event.currentTarget.value = "";
                      }}
                    />
                    <button type="button" onClick={() => addPicker.current?.click()}>Add images</button>
                  </>
                )}
              </div>
            </div>
            {multiple && (
              <ol className="query-files" aria-label="Query images">
                {files.map((image, position) => (
                  <QueryFile
                    key={`${position}-${image.name}-${image.lastModified}`}
                    file={image}
                    position={position}
                    remove={() => updateFiles(files.filter((_, index) => position !== index))}
                  />
                ))}
              </ol>
            )}
            {file && !multiple && (editingCrop ? (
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
                {(index?.capabilities.intents ?? ["exact", "copy"] as const).filter((choice) => !multiple || supportsCombination(choice)).map((choice) => (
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
            {multiple && (
              <label className="select-field">
                Combine results
                <select value={combination} onChange={(event) => {
                  clearResult();
                  setCombination(event.currentTarget.value === "intersection" ? "intersection" : "union");
                }}>
                  <option value="union">Match any image</option>
                  <option value="intersection">Match every image</option>
                </select>
              </label>
            )}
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
        <Results result={resultMatchesQuery ? result : undefined} busy={busy} progress={progress} queryPreview={preview} />
      </div>
    </>
  );
}

function QueryFile({ file, position, remove }: { file: File; position: number; remove: () => void }) {
  const [preview, setPreview] = useState<string>();

  useEffect(() => {
    const url = URL.createObjectURL(file);
    setPreview(url);
    return () => URL.revokeObjectURL(url);
  }, [file]);

  return (
    <li>
      {preview && <img src={preview} alt="" />}
      <span className="filename" title={file.name}>{position + 1}. {file.name}</span>
      <button type="button" aria-label={`Remove query ${position + 1}, ${file.name}`} onClick={remove}>Remove</button>
    </li>
  );
}
