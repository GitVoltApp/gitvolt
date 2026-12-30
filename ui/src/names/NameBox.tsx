import { LoaderCircle } from 'lucide-react';
import { useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import './nameBox.css';
import { registerAppSlot } from '../app/slots';
import { useRuntime } from '../app/runtime';
import { FormPanel } from '../ui/FormPanel';
import { closeNameBox, nameError, patchNameBox, recheckNameBox, submitNameBox, untouched, useNameBox, type NameBox } from './store';

/** A field left with nothing typed: close once focus has really moved elsewhere in the app. Not a
 * blur the field gets straight back (a webview refocusing on a click in it), nor the window
 * losing focus (switching apps). */
function whenLeft(field: HTMLElement | null, left: () => void): void {
  requestAnimationFrame(() => {
    if (field && document.activeElement !== field && field.isConnected && document.hasFocus()) left();
  });
}

/** The open box's fields, wherever it is: its name, its hint or error, an annotated tag's message. */
export function NameBoxField() {
  const box = useNameBox((s) => s.box);
  return box && <Field key={box.id} box={box} />;
}

function Field({ box }: { box: NameBox }) {
  const { id, spec } = box;
  const [focused, setFocused] = useState(false);
  const noteId = useId();
  const name = useRef<HTMLInputElement>(null);
  const message = useRef<HTMLTextAreaElement>(null);
  // The names taken are the sidebar's: checked again when it's read again.
  useRuntime((s) => s.tabs[box.tabId]?.sidebar);
  const live = nameError(box);
  const error = live ?? box.failed;
  const onMessage = box.message !== null;
  const floating = box.place.kind === 'float';
  // It opens with the keyboard, its text selected; back on screen (its row scrolled away, or moved), only if it had it.
  useLayoutEffect(() => {
    if (useNameBox.getState().box?.keys !== 'name' || !name.current) return;
    name.current.focus({ preventScroll: true });
    if (untouched(useNameBox.getState().box!)) name.current.select();
  }, []);
  useLayoutEffect(() => { if (box.keys === 'message') message.current?.focus({ preventScroll: true }); }, [box.keys, onMessage]);
  const onKeyDown = (e: KeyboardEvent<HTMLElement>, inMessage: boolean) => {
    // The graph's and the tree's keys aren't for the text.
    e.stopPropagation();
    if (e.key === 'Escape') {
      e.preventDefault();
      closeNameBox(id);
    } else if (e.key === 'Enter' && !e.nativeEvent.isComposing && !(inMessage && e.shiftKey)) {
      e.preventDefault();
      void submitNameBox(id, { alt: e.ctrlKey || e.metaKey, inMessage });
    }
  };
  const note = error
    ? <span id={noteId} className="name-box-note error" role="alert">{error}</span>
    : (focused || onMessage || floating) && <span id={noteId} className="name-box-note">{onMessage && spec.message ? spec.message.hint : spec.hint}</span>;
  return (
    <span className={`name-box is-${box.place.kind}`}>
      <span className={`name-box-field${box.busy ? ' is-busy' : ''}`}>
        <input
          ref={name}
          className={`name-box-input${error ? ' invalid' : ''}`}
          aria-label={spec.label}
          aria-invalid={!!error || undefined}
          aria-describedby={noteId}
          aria-busy={box.busy || undefined}
          placeholder={spec.placeholder}
          spellCheck={false}
          readOnly={box.busy}
          value={box.value}
          onChange={(e) => patchNameBox(id, { value: e.target.value, failed: null })}
          onFocus={() => { setFocused(true); patchNameBox(id, { keys: 'name' }); }}
          onBlur={() => {
            setFocused(false);
            whenLeft(name.current, () => {
              const now = useNameBox.getState().box;
              if (now?.id !== id || now.keys === 'message') return;
              patchNameBox(id, { keys: null });
              if (untouched(now)) closeNameBox(id);
            });
          }}
          onKeyDown={(e) => onKeyDown(e, false)}
        />
        {box.busy && <LoaderCircle size={12} className="name-box-busy spin" aria-hidden />}
      </span>
      {onMessage && spec.message
        ? (
          <span className="name-box-below">
            <textarea
              ref={message}
              className="name-box-message"
              aria-label={spec.message.label}
              placeholder={spec.message.placeholder}
              rows={3}
              readOnly={box.busy}
              value={box.message ?? ''}
              onChange={(e) => patchNameBox(id, { message: e.target.value, failed: null })}
              onFocus={() => patchNameBox(id, { keys: 'message' })}
              onBlur={() => whenLeft(message.current, () => { if (useNameBox.getState().box?.keys === 'message') patchNameBox(id, { keys: null }); })}
              onKeyDown={(e) => onKeyDown(e, true)}
            />
            {note}
          </span>
        )
        : note && box.place.kind === 'side' ? <Under field={name}>{note}</Under> : note}
    </span>
  );
}

/** What's under a field in a list that would clip it: over the window, following the field as the list scrolls. */
function Under({ field, children }: { field: RefObject<HTMLElement | null>; children: ReactNode }) {
  const [at, setAt] = useState<CSSProperties | null>(null);
  useLayoutEffect(() => {
    const place = () => { const r = field.current?.getBoundingClientRect(); if (r) setAt({ left: r.left, top: r.bottom + 3 }); };
    place();
    window.addEventListener('scroll', place, true);
    window.addEventListener('resize', place);
    return () => { window.removeEventListener('scroll', place, true); window.removeEventListener('resize', place); };
  }, [field]);
  return createPortal(<span className="name-box-under" style={at ?? { visibility: 'hidden' }}>{children}</span>, document.body);
}

/** The panel for a box with no row to be on; and what follows the repository for a box anywhere. */
export function NameBoxHost() {
  const box = useNameBox((s) => s.box);
  const sidebar = useRuntime((s) => (box ? s.tabs[box.tabId]?.sidebar : undefined));
  const graph = useRuntime((s) => (box ? s.tabs[box.tabId]?.graph : undefined));
  useEffect(recheckNameBox, [sidebar, graph]);
  if (box?.place.kind !== 'float') return null;
  // The panel's keys are a dialog's, which the fields' own handlers never see.
  const onKey = (e: globalThis.KeyboardEvent): boolean => {
    const inMessage = e.target instanceof HTMLTextAreaElement;
    if (e.key !== 'Enter' || e.isComposing || (inMessage && e.shiftKey)) return false;
    void submitNameBox(box.id, { alt: e.ctrlKey || e.metaKey, inMessage });
    return true;
  };
  return (
    <FormPanel key={box.id} title={box.spec.title} from={box.place.from} typed={!untouched(box)} close={() => closeNameBox(box.id)} width={380} onKey={onKey}>
      <NameBoxField />
    </FormPanel>
  );
}

const off = registerAppSlot('overlay', 'nameBox', NameBoxHost);
import.meta.hot?.dispose(off);
