import { useEffect, useRef, useState } from 'react';
import { isWindowBlur, refocusWhenWindowReturns } from '../ui/windowBlur';
import { DEFAULT_STEP, stepLabel, ZOOM_STEPS } from './zoom';

/**
 * The toolbar's zoom (the image diff's, a video's): Fit, the ladder's slider (a double click
 * resets to 100%), and the zoom %, which a click makes editable. `step`: the rung the slider
 * shows; `pct`: the exact zoom, which Fit or a typed % rarely puts on a rung.
 */
export function ZoomControls({ fit, step, pct, onFit, onStep, onScale }: { fit: boolean; step: number; pct: number; onFit: () => void; onStep: (i: number) => void; onScale: (scale: number) => void }) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (editing) { inputRef.current?.focus(); inputRef.current?.select(); }
  }, [editing]);

  // Click the zoom % to edit it as a number. `<input type="text">` (not `type="number"`) so
  // the key router's own text-box check (`isTextInput`, repo/escape.ts) recognises it: Esc is then
  // never treated as the app's close-file key while editing, and the input's own handler below
  // owns it instead, as required.
  const start = () => {
    setDraft(String(pct));
    setEditing(true);
  };
  /** The typed %, clamped to the zoom range. */
  const commit = () => {
    const n = Number(draft);
    if (Number.isFinite(n) && n > 0) onScale(Math.min(ZOOM_STEPS[ZOOM_STEPS.length - 1], Math.max(ZOOM_STEPS[0], n / 100)));
    setEditing(false);
  };

  return (
    <div className="image-zoom">
      {/* Fit is its own button, not the slider's bottom stop — the slider's minimum is
          now a fixed ladder rung. */}
      <button type="button" className="zoom-fit" aria-pressed={fit} onClick={onFit}>Fit</button>
      <input
        type="range"
        min={0}
        max={ZOOM_STEPS.length - 1}
        step={1}
        value={step}
        aria-label="Zoom"
        aria-valuetext={stepLabel(ZOOM_STEPS[step])}
        onChange={(e) => onStep(Number(e.target.value))}
        onDoubleClick={() => onStep(DEFAULT_STEP)} // Reset to 100%
      />
      {editing ? (
        <input
          ref={inputRef}
          type="text"
          inputMode="numeric"
          className="zoom-input"
          data-testid="zoom-input"
          aria-label="Zoom percentage"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') { e.preventDefault(); commit(); }
            else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setEditing(false); }
          }}
          onBlur={(e) => {
            // The WM's focus bounce on a press inside the field isn't leaving it.
            if (isWindowBlur()) return refocusWhenWindowReturns(e.currentTarget);
            commit();
          }}
        />
      ) : (
        // Click to edit an exact %.
        <button type="button" className="zoom-value" data-testid="zoom-label" onClick={start}>{pct}%</button>
      )}
    </div>
  );
}
