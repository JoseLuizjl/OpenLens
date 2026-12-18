import { useEffect, useState } from "react";
import { readModelInventory, type LocalModel, type ModelInventory } from "./api";

const ARTIFACT_STATES: Record<LocalModel["artifact_state"], string> = {
  present: "Artifact present",
  missing: "Artifact missing",
  size_mismatch: "Artifact size differs",
  invalid_type: "Invalid artifact file",
};

const PROVIDERS: Record<LocalModel["providers"][number], string> = {
  cpu: "CPU",
  cuda: "CUDA",
  directml: "DirectML",
  coreml: "Core ML",
};

export function Models() {
  const [history, setHistory] = useState<string[]>([]);
  const [reload, setReload] = useState(0);
  const [page, setPage] = useState<ModelInventory>();
  const [error, setError] = useState<string>();
  const after = history.at(-1);
  const next = page?.next_after;

  useEffect(() => {
    const request = new AbortController();
    setPage(undefined);
    setError(undefined);
    readModelInventory(after, request.signal)
      .then((inventory) => { if (!request.signal.aborted) setPage(inventory); })
      .catch((failure: unknown) => {
        if (!request.signal.aborted) {
          setError(failure instanceof Error ? failure.message : "The local model registry could not be read.");
        }
      });
    return () => request.abort();
  }, [after, reload]);

  return (
    <section className="models" aria-labelledby="models-heading">
      <h1 id="models-heading">Models</h1>
      <button type="button" onClick={() => setReload((value) => value + 1)} disabled={!page && !error}>
        Refresh models
      </button>
      {error && <p className="search-error" role="alert">{error}</p>}
      {!page && !error && <p role="status">Loading models…</p>}
      {page && page.models.length === 0 && <p>{after ? "No more installed model revisions." : "No local model artifacts installed."}</p>}
      {page && page.models.length > 0 && (
        <ul className="model-list" aria-label="Installed model revisions">
          {page.models.map((model) => (
            <li key={`${model.id}@${model.revision}`}>
              <article aria-label={`${model.id} ${model.revision}`}>
                <div className="job-heading">
                  <h2>{model.id}</h2>
                  <span>{ARTIFACT_STATES[model.artifact_state]}</span>
                </div>
                <p>{model.architecture}</p>
                <dl className="model-details">
                  <div><dt>Revision</dt><dd>{model.revision}</dd></div>
                  <div><dt>License</dt><dd>{model.license}</dd></div>
                  <div><dt>Artifact</dt><dd>{model.format.toUpperCase()}, {model.size_bytes.toLocaleString()} bytes</dd></div>
                  <div><dt>Providers</dt><dd>{model.providers.map((provider) => PROVIDERS[provider]).join(", ")}</dd></div>
                  {model.purpose && <div><dt>Purpose</dt><dd>{model.purpose}</dd></div>}
                </dl>
              </article>
            </li>
          ))}
        </ul>
      )}
      {(history.length > 0 || next) && (
        <div className="query-actions">
          <button type="button" onClick={() => setHistory((items) => items.slice(0, -1))} disabled={!history.length}>Previous page</button>
          <button type="button" onClick={() => { if (next) setHistory((items) => [...items, next]); }} disabled={!next}>Next page</button>
        </div>
      )}
    </section>
  );
}
