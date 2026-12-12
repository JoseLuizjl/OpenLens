import { useEffect, useRef, useState } from "react";
import type { PointerEvent } from "react";

interface Point { x: number; y: number }
interface Bounds { left: number; top: number; width: number; height: number }

const FIELDS: readonly { key: keyof Bounds; label: string; minimum: number }[] = [
  { key: "left", label: "Left (%)", minimum: 0 },
  { key: "top", label: "Top (%)", minimum: 0 },
  { key: "width", label: "Width (%)", minimum: 1 },
  { key: "height", label: "Height (%)", minimum: 1 },
];

function valid(bounds: Bounds): boolean {
  return bounds.left >= 0 && bounds.top >= 0 && bounds.width > 0 && bounds.height > 0
    && bounds.left + bounds.width <= 100 && bounds.top + bounds.height <= 100;
}

function position(event: PointerEvent<HTMLCanvasElement>): Point {
  const rectangle = event.currentTarget.getBoundingClientRect();
  const percent = (value: number, start: number, length: number) =>
    Math.max(0, Math.min(100, Math.round(100 * (value - start) / length)));
  return {
    x: percent(event.clientX, rectangle.left, rectangle.width),
    y: percent(event.clientY, rectangle.top, rectangle.height),
  };
}

export function CropEditor({ file, onApply, onCancel, maxSize }: {
  file: File;
  onApply: (file: File) => void;
  onCancel: () => void;
  maxSize: number;
}) {
  const [image, setImage] = useState<ImageBitmap>();
  const [bounds, setBounds] = useState<Bounds>({ left: 0, top: 0, width: 100, height: 100 });
  const [error, setError] = useState<string>();
  const [encoding, setEncoding] = useState(false);
  const canvas = useRef<HTMLCanvasElement>(null);
  const dragStart = useRef<Point | null>(null);
  const active = useRef(false);

  useEffect(() => {
    active.current = true;
    let bitmap: ImageBitmap | undefined;
    let cancelled = false;
    createImageBitmap(file, { imageOrientation: "from-image" }).then((decoded) => {
      bitmap = decoded;
      if (cancelled) {
        decoded.close();
        return;
      }
      if (decoded.width > 8192 || decoded.height > 8192 || decoded.width * decoded.height > 16777216) {
        setError("This image is too large to edit.");
      } else {
        setImage(decoded);
      }
    }).catch(() => {
      if (!cancelled) setError("This image could not be opened for cropping.");
    });
    return () => {
      active.current = false;
      cancelled = true;
      bitmap?.close();
    };
  }, [file]);

  useEffect(() => {
    const surface = canvas.current;
    const context = surface?.getContext("2d");
    if (!surface || !context || !image) return;
    const scale = Math.min(1, 500 / image.width, 400 / image.height);
    const width = Math.max(1, Math.round(image.width * scale));
    const height = Math.max(1, Math.round(image.height * scale));
    surface.width = width;
    surface.height = height;
    context.drawImage(image, 0, 0, width, height);
    if (!valid(bounds)) return;
    const left = bounds.left * width / 100;
    const top = bounds.top * height / 100;
    const cropWidth = bounds.width * width / 100;
    const cropHeight = bounds.height * height / 100;
    context.fillStyle = "rgba(0, 0, 0, 0.5)";
    context.beginPath();
    context.rect(0, 0, width, height);
    context.rect(left, top, cropWidth, cropHeight);
    context.fill("evenodd");
    context.strokeStyle = "#fff";
    context.strokeRect(left, top, cropWidth, cropHeight);
  }, [bounds, image]);

  function drag(event: PointerEvent<HTMLCanvasElement>) {
    const start = dragStart.current;
    if (!start) return;
    const end = position(event);
    setBounds({
      left: Math.min(start.x, end.x),
      top: Math.min(start.y, end.y),
      width: Math.abs(start.x - end.x),
      height: Math.abs(start.y - end.y),
    });
  }

  function apply() {
    if (!image || !valid(bounds)) return;
    const left = Math.min(image.width - 1, Math.floor(bounds.left * image.width / 100));
    const top = Math.min(image.height - 1, Math.floor(bounds.top * image.height / 100));
    const width = Math.ceil((bounds.left + bounds.width) * image.width / 100) - left;
    const height = Math.ceil((bounds.top + bounds.height) * image.height / 100) - top;
    const cropped = document.createElement("canvas");
    cropped.width = width;
    cropped.height = height;
    const context = cropped.getContext("2d");
    if (!context) {
      setError("This browser could not create the crop.");
      return;
    }
    setEncoding(true);
    setError(undefined);
    context.drawImage(image, left, top, width, height, 0, 0, width, height);
    cropped.toBlob((blob) => {
      if (!active.current) return;
      setEncoding(false);
      if (!blob || blob.size > maxSize) {
        setError("The crop exceeds the image upload limit or could not be encoded. Try a smaller region.");
      } else {
        onApply(new File([blob], file.name, { type: "image/png" }));
      }
    }, "image/png");
  }

  return (
    <fieldset className="crop-editor">
      <legend>Crop image</legend>
      {image && (
        <canvas
          ref={canvas}
          role="img"
          aria-label="Crop preview"
          onPointerDown={(event) => {
            if (event.button !== 0) return;
            dragStart.current = position(event);
            event.currentTarget.setPointerCapture(event.pointerId);
          }}
          onPointerMove={drag}
          onPointerUp={(event) => { drag(event); dragStart.current = null; }}
          onPointerCancel={() => { dragStart.current = null; }}
        />
      )}
      <div className="crop-fields">
        {FIELDS.map(({ key, label, minimum }) => (
          <label className="select-field" key={key}>
            {label}
            <input
              type="number"
              min={minimum}
              max={100}
              step={1}
              value={bounds[key]}
              onChange={(event) => setBounds({ ...bounds, [key]: Number(event.currentTarget.value) })}
            />
          </label>
        ))}
      </div>
      {error && <p className="search-error" role="alert">{error}</p>}
      <div className="query-actions">
        <button type="button" disabled={!image || !valid(bounds) || encoding} onClick={apply}>Apply crop</button>
        <button type="button" onClick={onCancel}>Cancel crop</button>
      </div>
    </fieldset>
  );
}
