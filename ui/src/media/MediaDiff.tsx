import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent, type ReactNode } from 'react';
import { formatBytes } from '../diff/format';
import { nearestStepIndex, nextStepIndex, wheelAccumulator, ZOOM_STEPS } from '../image/zoom';
import { ZoomControls } from '../image/ZoomControls';
import { videoFormat } from '../markdown/videos';
import { ArrowGlyph } from '../ui/ArrowGlyph';
import { HoverTooltip } from '../ui/HoverTooltip';
import { fontName, type FontName } from './fontName';
import type { MediaSource } from './sources';
import { CENTRE, CONTROLS_PX, cropsVideo, panFocus, videoBox, videoFit, videoPlacement, viewOf, zoomFocus, type Dim, type Focus } from './videoZoom';
import '../image/image.css';
import './media.css';

/** A codec an MP4 names, as `canPlayType` asks for it: the container alone says nothing (stock
 * Chromium demuxes MP4 but has no H.264 or HEVC decoder). */
const CODEC_TYPE: Record<string, string> = { 'H.264': 'avc1.42E01E', HEVC: 'hvc1.1.6.L93.B0', AV1: 'av01.0.05M.08', VP9: 'vp09.00.10.08' };

/** Whether the webview says it can play this type (`canPlayType` isn't ""): no means certainly not;
 * a "maybe" that fails shows as an `error` on the element. */
export function canPlay(kind: 'audio' | 'video', mime: string, codec: string | null): boolean {
  const codecs = codec ? CODEC_TYPE[codec] : undefined;
  return document.createElement(kind).canPlayType(codecs ? `${mime}; codecs="${codecs}"` : mime) !== '';
}

const PANGRAM = 'The quick brown fox jumps over the lazy dog';
const SAMPLE_SIZES = [12, 18, 24, 36, 48];
/** Basic Latin's printable characters, U+0021–U+007E. */
const GLYPHS = Array.from({ length: 0x7e - 0x20 }, (_, i) => String.fromCharCode(0x21 + i));

type Single = 'added' | 'deleted' | null;
const NO_BYTES = new Uint8Array();

/** An audio or video side: the native player (never autoplayed), or, for a format the webview
 * can't play, a note with Open in and the way to the hex view. */
function PlayerPane({ side, label, openIn, onShowHex, zoom }: { side: MediaSource; label: string | null; openIn?: ReactNode; onShowHex?: () => void; zoom: VideoZoom }) {
  const kind = side.kind === 'audio' ? 'audio' : 'video';
  const codec = side.codec ?? null;
  const supported = useMemo(() => canPlay(kind, side.mime, codec), [kind, side.mime, codec]);
  const [failed, setFailed] = useState(false);
  const playable = !failed && supported;
  const what = kind === 'audio' ? 'audio file' : 'video';
  return (
    <div className={`media-pane media-${kind}-pane`} data-testid="media-pane">
      {label && <span className="media-label">{label}</span>}
      {playable ? (
        kind === 'audio'
          ? <audio className="media-audio" src={side.url} controls preload="metadata" aria-label={label ? `${label} audio` : 'Audio'} onError={() => setFailed(true)} />
          : <VideoPlayer src={side.url} label={label ? `${label} video` : 'Video'} zoom={zoom} onError={() => setFailed(true)} />
      ) : (
        <div className="media-unplayable" role="note">
          <span>{`This ${what}'s format (${videoFormat(side.mime, codec)}) can't play here`}</span>
          <span className="media-actions">
            {openIn}
            {onShowHex && <button type="button" className="text-button" onClick={onShowHex}>Show hex</button>}
          </span>
        </div>
      )}
    </div>
  );
}

/** What a side's video is shown at: the diff's one zoom (`scale`, `focus`), in its pane's `room`
 * (unmeasured: 0×0, and the stylesheet's own fit). `dim`: the video's own size, once known. */
interface VideoZoom {
  dim: Dim | null;
  room: Dim;
  scale: number;
  focus: Focus;
  crop: boolean;
  onDim: (d: Dim) => void;
  onPan: (dx: number, dy: number) => void;
}

/** A video, its first frame shown clear: Chromium's controls cover a paused video's frame (all of
 * a small one), so they show only while the pointer is on it or it has focus (Tab reaches it,
 * and Space plays), and from its first play on. Overlaid: showing them moves nothing.
 * Zoomed past its pane, it's clipped there and a drag pans it (a press on its controls doesn't). */
function VideoPlayer({ src, label, zoom, onError }: { src: string; label: string; zoom: VideoZoom; onError: () => void }) {
  const [hover, setHover] = useState(false);
  const [focus, setFocus] = useState(false);
  const [played, setPlayed] = useState(false);
  const drag = useRef<{ x: number; y: number; moved: boolean } | null>(null);
  const dragged = useRef(false);
  const { dim, room, scale } = zoom;
  const sized = dim !== null && room.w > 0 && room.h > 0;
  const box = sized ? videoBox(dim, scale, room) : null;
  const pannable = sized && box !== null && (dim.w * scale > box.w + 0.5 || dim.h * scale > box.h + 0.5);
  const placed: CSSProperties | undefined = sized && box ? { ...videoPlacement(viewOf(zoom.focus, dim, scale, box), dim, box, zoom.crop), position: 'absolute', maxWidth: 'none', maxHeight: 'none' } : undefined;
  const endDrag = () => { drag.current = null; };
  const video = (
    <video
      className={pannable ? 'media-video media-video-pannable' : 'media-video'}
      src={src}
      controls={hover || focus || played}
      preload="metadata"
      playsInline
      tabIndex={0}
      aria-label={label}
      style={placed}
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
      onFocus={() => setFocus(true)}
      onBlur={() => setFocus(false)}
      onPlay={() => setPlayed(true)}
      onError={onError}
      onLoadedMetadata={(e) => { if (e.currentTarget.videoWidth > 0) zoom.onDim({ w: e.currentTarget.videoWidth, h: e.currentTarget.videoHeight }); }}
      onPointerDown={(e: PointerEvent<HTMLVideoElement>) => {
        dragged.current = false;
        const r = e.currentTarget.getBoundingClientRect();
        if (e.button !== 0 || !pannable || e.clientY > r.bottom - Math.min(CONTROLS_PX, r.height / 3)) return;
        e.currentTarget.setPointerCapture?.(e.pointerId);
        drag.current = { x: e.clientX, y: e.clientY, moved: false };
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (!d) return;
        if ((e.buttons & 1) === 0) return endDrag();
        if (!d.moved && Math.hypot(e.clientX - d.x, e.clientY - d.y) < 3) return;
        zoom.onPan(e.clientX - d.x, e.clientY - d.y);
        drag.current = { x: e.clientX, y: e.clientY, moved: true };
        dragged.current = true;
      }}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onLostPointerCapture={endDrag}
      // A drag's release isn't a click: the picture doesn't play or pause.
      onClickCapture={(e) => {
        if (!dragged.current) return;
        dragged.current = false;
        e.preventDefault();
        e.stopPropagation();
      }}
    />
  );
  return <div className="media-video-box" style={box ? { width: box.w, height: box.h } : { display: 'contents' }}>{video}</div>;
}

let faces = 0;
type FaceState = { status: 'loading' } | { status: 'ready'; family: string } | { status: 'failed' };

/** The bytes as a FontFace (from the buffer: no URL, so no `font-src` source), in the document's
 * fonts while shown; and the font's own name, read from its `name` table. */
function useFontFace(bytes: Uint8Array<ArrayBuffer>) {
  const [face, setFace] = useState<FaceState>({ status: 'loading' });
  const [name, setName] = useState<FontName | null>(null);
  useEffect(() => {
    let live = true;
    setFace({ status: 'loading' });
    setName(null);
    void fontName(bytes).then((n) => { if (live) setName(n); }, () => {});
    if (typeof FontFace === 'undefined') {
      setFace({ status: 'failed' });
      return () => { live = false; };
    }
    const family = `gitvolt-font-preview-${++faces}`;
    let font: FontFace | null = null;
    try {
      font = new FontFace(family, bytes);
    } catch {
      setFace({ status: 'failed' });
    }
    font?.load().then((loaded) => {
      if (!live) return;
      document.fonts.add(loaded);
      setFace({ status: 'ready', family });
    }, () => { if (live) setFace({ status: 'failed' }); });
    return () => {
      live = false;
      if (font) document.fonts.delete(font);
    };
  }, [bytes]);
  return { face, name };
}

/** A font side: its name and style, a pangram at a few sizes, and Basic Latin's glyphs. */
function FontPane({ bytes, label }: { bytes: Uint8Array<ArrayBuffer>; label: string | null }) {
  const { face, name } = useFontFace(bytes);
  return (
    <div className="media-pane media-font-pane" data-testid="media-pane">
      {label && <span className="media-label">{label}</span>}
      {/* Its line is kept while the name is read, so the samples don't move when it arrives. */}
      <div className="font-name" data-testid="font-name">{name ? [name.family, name.style].filter(Boolean).join(' · ') : ' '}</div>
      {face.status === 'failed' && <div className="media-unplayable" role="note">This font couldn&apos;t be loaded</div>}
      {face.status === 'loading' && <div className="media-loading" aria-busy="true">Loading…</div>}
      {face.status === 'ready' && (
        <div className="font-sample" style={{ fontFamily: `"${face.family}"` }}>
          {SAMPLE_SIZES.map((px) => (
            <div key={px} className="font-line">
              <span className="font-size">{px}</span>
              <span style={{ fontSize: px }}>{PANGRAM}</span>
            </div>
          ))}
          <div className="font-glyphs" data-testid="font-glyphs">
            {GLYPHS.map((g) => <span key={g}>{g}</span>)}
          </div>
        </div>
      )}
    </div>
  );
}

/**
 * Audio, video and fonts (ui/src/media), laid out as the image diff is: both sides side by side,
 * labelled, with their sizes in the toolbar; an added or deleted file (`single`), or File View's
 * one revision, shows only its side. `source` (the hex view) shows instead while its toggle is on.
 * `openIn`: the file's Open in control, offered where a format can't play: on the new side (or the
 * one side there is), the version it opens.
 * A video zooms as an image does (Fit, the slider, Ctrl+wheel, a typed %), both sides together at
 * one zoom, opening fitted; zoomed past its pane, a drag pans it.
 */
export function MediaDiff({ old, new: neu, single = null, source, onSourceChange, openIn }: { old: MediaSource | null; new: MediaSource | null; single?: Single; source?: ReactNode; onSourceChange?: (on: boolean) => void; openIn?: ReactNode }) {
  const both = old !== null && neu !== null;
  const [showSource, setSource] = useState(false);
  const setShowSource = (on: boolean) => {
    setSource(on);
    onSourceChange?.(on);
  };
  // Gone (another file, File View): the hex view is off, so the panel's text tools go too, as for
  // an image's.
  const reportSource = useRef(onSourceChange);
  reportSource.current = onSourceChange;
  const sourceNow = useRef(showSource);
  sourceNow.current = showSource;
  useEffect(() => {
    if (sourceNow.current) reportSource.current?.(true);
    return () => reportSource.current?.(false);
  }, []);
  const hasVideo = old?.kind === 'video' || neu?.kind === 'video';
  // The zoom: Fit (`fit`, kept across a resize) or an exact scale; and the part of the picture shown.
  const [zoom, setZoom] = useState<{ fit: boolean; scale: number }>({ fit: true, scale: 1 });
  const [focus, setFocusState] = useState<Focus>(CENTRE);
  const [dims, setDims] = useState<Record<string, Dim>>({});
  const [room, setRoom] = useState<Dim>({ w: 0, h: 0 });
  const crop = useMemo(cropsVideo, []);
  const stageRef = useRef<HTMLDivElement>(null);
  const wheelStep = useMemo(wheelAccumulator, []);
  const shown = [old, neu].flatMap((s) => (s?.kind === 'video' && dims[s.url] ? [dims[s.url]] : []));
  const content = { w: Math.max(0, ...shown.map((d) => d.w)), h: Math.max(0, ...shown.map((d) => d.h)) };
  const fitted = videoFit(content, room);
  const scale = zoom.fit ? fitted : zoom.scale;
  /** A zoom to `to`, keeping the picture's point at `at` (px from its box's centre) where it is. */
  const zoomTo = (to: number, at?: { url: string; x: number; y: number }) => {
    const d = at && dims[at.url];
    if (d && room.w > 0) setFocusState((f) => zoomFocus(f, at, d, scale, to, videoBox(d, scale, room)));
    setZoom({ fit: false, scale: to });
  };
  const fit = () => {
    setZoom({ fit: true, scale: fitted });
    setFocusState(CENTRE);
  };
  const latest = useRef({ zoomTo, scale });
  latest.current = { zoomTo, scale };

  // The panes' room, as `.media-video`'s max-width and max-height give it: the pane's inside, 32 px
  // less high (the label above it).
  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage || !hasVideo) return;
    const measure = () => {
      const pane = stage.querySelector<HTMLElement>('.media-pane');
      const w = pane ? pane.clientWidth - 32 : 0;
      const h = pane ? pane.clientHeight - 64 : 0;
      setRoom((r) => (r.w === w && r.h === h ? r : { w: Math.max(0, w), h: Math.max(0, h) }));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(stage);
    // Ctrl+wheel zooms around the pointer; non-passive, or the browser zooms the whole webview.
    const onWheel = (e: globalThis.WheelEvent) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      const dir = wheelStep(e);
      if (dir === 0) return;
      const box = (e.target as HTMLElement).closest<HTMLElement>('.media-video-box');
      const url = box?.querySelector('video')?.getAttribute('src');
      const r = box?.getBoundingClientRect();
      const { zoomTo: to, scale: now } = latest.current;
      to(ZOOM_STEPS[nextStepIndex(now, dir)], url && r ? { url, x: e.clientX - r.left - r.width / 2, y: e.clientY - r.top - r.height / 2 } : undefined);
    };
    stage.addEventListener('wheel', onWheel, { passive: false });
    return () => {
      ro.disconnect();
      stage.removeEventListener('wheel', onWheel);
    };
  }, [hasVideo, showSource, wheelStep]);

  const videoZoom = (side: MediaSource): VideoZoom => {
    const dim = dims[side.url] ?? null;
    return {
      dim,
      room,
      scale,
      focus,
      crop,
      onDim: (d) => setDims((all) => (all[side.url]?.w === d.w && all[side.url]?.h === d.h ? all : { ...all, [side.url]: d })),
      onPan: (dx, dy) => { if (dim) setFocusState((f) => panFocus(f, dx, dy, dim, scale, videoBox(dim, scale, room))); },
    };
  };
  const sizes = both
    ? <>{formatBytes(old.size)} <ArrowGlyph /> {formatBytes(neu.size)}</>
    : <>{formatBytes((old ?? neu)?.size)}{single && ` (${single})`}</>;
  const metaText = both ? `${formatBytes(old.size)} → ${formatBytes(neu.size)}` : `${formatBytes((old ?? neu)?.size)}${single ? ` (${single})` : ''}`;
  const pane = (side: MediaSource, label: string | null) => side.kind === 'font'
    ? <FontPane key={side.url} bytes={side.bytes ?? NO_BYTES} label={label} />
    : <PlayerPane key={side.url} side={side} label={label} openIn={side === neu || !both ? openIn : undefined} onShowHex={source ? () => setShowSource(true) : undefined} zoom={videoZoom(side)} />;
  return (
    <div className="media-diff">
      <div className="image-toolbar" role="toolbar" aria-label="Media options">
        {source && <button type="button" className="toggle" aria-pressed={showSource} onClick={() => setShowSource(!showSource)}>Hex</button>}
        {hasVideo && <ZoomControls fit={zoom.fit} step={nearestStepIndex(scale)} pct={Math.round(scale * 100)} onFit={fit} onStep={(i) => zoomTo(ZOOM_STEPS[i])} onScale={(s) => zoomTo(s)} />}
        <HoverTooltip content={metaText}>
          <span className="dim image-meta" data-testid="media-meta">{sizes}</span>
        </HoverTooltip>
      </div>
      {showSource && source ? (
        <div className="image-source">{source}</div>
      ) : (
        <div ref={stageRef} className="media-stage">
          {old && pane(old, both ? 'Old' : null)}
          {both && <div className="side-divider" aria-hidden="true" />}
          {neu && pane(neu, both ? 'New' : null)}
        </div>
      )}
    </div>
  );
}
