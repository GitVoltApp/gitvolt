import { useEffect, useLayoutEffect, useRef } from 'react';
import { isWindowBlur, refocusWhenWindowReturns } from './windowBlur';

/** What ended an inline name: Enter, Esc, or the keyboard going elsewhere. */
export type NamedBy = 'enter' | 'escape' | 'blur';

/**
 * A name typed in place of the one it changes, all of it selected: a tab's, a group of repositories'. Enter commits, Esc
 * cancels (null), a blur (a click outside) commits; only the first of them counts (unmounting the focused input can blur
 * it once more), and none once it's gone. `required`: Enter on an empty one does nothing, and leaving it cancels.
 */
export function InlineNameInput({ label, className, initial = '', placeholder, required = false, onDone }: {
  label: string; className: string; initial?: string; placeholder?: string; required?: boolean; onDone(value: string | null, by: NamedBy): void;
}) {
  const ref = useRef<HTMLInputElement>(null);
  const done = useRef(false);
  useEffect(() => { ref.current?.select(); }, []);
  useLayoutEffect(() => {
    done.current = false;
    return () => { done.current = true; };
  }, []);
  const end = (value: string | null, by: NamedBy) => {
    if (done.current) return;
    done.current = true;
    onDone(value, by);
  };
  return (
    <input
      ref={ref}
      autoFocus
      className={className}
      aria-label={label}
      placeholder={placeholder}
      defaultValue={initial}
      // The input is in what it names: its presses and clicks are the caret's, not the tab's or the row's
      // (no tab switch, no drag start, no rename restart on a double-click to select a word).
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onPointerDown={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation(); // the strip's and the tree's keys (arrows, Home/End, Space) aren't for the text
        const { value } = e.currentTarget;
        if (e.key === 'Enter' && !e.nativeEvent.isComposing && (!required || value.trim())) end(value, 'enter');
        if (e.key === 'Escape') end(null, 'escape');
      }}
      onBlur={(e) => {
        // The window losing focus (the WM's focus bounce on every press under GNOME) isn't a click
        // outside: keep editing, caret back once the window returns.
        if (isWindowBlur()) return refocusWhenWindowReturns(e.currentTarget, () => !done.current);
        const { value } = e.currentTarget;
        end(required && !value.trim() ? null : value, 'blur');
      }}
    />
  );
}
