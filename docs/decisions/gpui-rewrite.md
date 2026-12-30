# GPUI rewrite: first slice and measurements

**Status:** the desktop app from 2.0 on; the CEF app is gone (below, "The CEF app's removal").
`crates/gitvolt-gpui` draws GitVolt's main view natively from the same `gitvolt-core`. It reads, and writes
through the same `Request`s as the web UI, so hooks, config, credentials and the journal behave the same.
**The rewrite's goal is the current look, 1:1. The app is ported but for what "Not there yet" and "Differences from the web UI" name, the largest being pages (they open in the browser) and videos where mpv isn't installed (they open in the system's player), and it has run on Linux only.**
The branch is on GitVolt 1.8.1 and main at 334b0eab, with the UI ported up to it (sections below), and the Keyboard Shortcuts panel as main's 05cc2ef.

## GitVolt 1.7.0 to 1.8.1 and main (334b0eab)

What their UI gained beyond de85bd2, `git log de85bd2..334b0eab -- ui/src crates/gitvolt-core/src/api`; the core's half
of each was already here, the branch building against their core:

- **Ported, stash just some files (`sync/stash.rs`, `wip/rows.rs`):** a WIP file's and folder's menu has "Stash staged
  changes" / "Stash unstaged changes" after Stage and Discard (`stashPush`'s `paths` and `part`), greyed by a queued
  commit, an operation in the worktree or a conflicted file under the folder, none on a submodule; "Add … to
  "<latest stash>"" beside it (`into`), its name cut as `shortStashName`; Ctrl+Alt+Shift+S on the open WIP file
  (`stash.file`). The undo labels are the core's journal's.
- **Ported, Merge with a merge commit (`refs/integrate.rs`):** a branch HEAD's could fast-forward to offers
  Fast-forward and, beside it, Merge (`mergeCommit`, both parents kept); diverged or not loaded, a plain merge. The
  drop menu reuses the rows.
- **Ported, window focus rechecks (`app/recheck.rs`):** `recheckRepo` 300 ms after the window gets the focus, a blur
  first cancelling it, one at a time.
- **Ported with the web UI's, View all files' ruler (`details/ruler.rs`, `fileRuler.ts`):** a list showing all files (a
  commit's, the WIP's Unstaged) has the scrollbar's lane always, with a mark where each change is among the rest in its
  status icon's colour, a collapsed folder one mark (its changes' kind, mixed modified, or conflicted if any is), only
  the rows the filter leaves; the view's slider, a press that centres there or holds it, a drag, the wheel. Its marks
  are `ruler_pieces`, cached on the rows: worked out when they change, not as the list scrolls.
- **Ported, the thumbs' hover (`ui/scrollbar.rs`'s `thumb_colour`):** every scrollbar thumb and ruler slider, those the
  views paint themselves too (the diff's ruler, scrollbar, minimap and sideways bar, hex, PDF, fonts, tables, rendered
  Markdown, the merge tool), is `scroll-thumb-hover-bg` under the pointer and while it's dragged, as Chromium's and
  Monaco's (whose `activeBackground` is the hover one); a minimap's slider at half their alpha, Monaco's
  `minimapSlider.*`. A painted thumb paints again only as the pointer comes onto it or leaves it (`pointer_on`). The
  table diff's ruler slider drags, as `bindRulerPointer`'s; the MR/PR view's scrollbar is the app's, dragged and paged.
- **Checked, from the Windows and macOS runs, as the web's:** the toolbar's labels under Keyboard Shortcuts are covered
  by the panel, not gone: it's 80 % of the window's height, centred (`.sc-modal`'s `80vh`), so with the separate title
  bar its top edge lands on the labels' row, as the web's would at that size. The spinner on `!5` is its running
  pipeline (the fake forge's fixture), the web's `LoaderCircle`. The old numbers' red strip beside added lines is
  Monaco's too (`gpui-verify-6/D-inline`). Ctrl+Alt+R opens Submit review under the review chip, as the web's
  (`ReviewChip`'s `review.submit`); in round 4's pair the web's MR view showed behind it because its Esc had closed the
  file first.
- **Fixed, idle work behind an ignored file (the core's watcher, so the CEF app too):** a session left alone took about
  1.3 % of a core in this build's own threads, and its `git status` children another 11 % (the CEF app beside it the
  same): a log a container appends to, in a tracked folder whose `.gitignore` ignores it, called for a status every 2 s
  (5 s in a worktree the tab doesn't show) for as long as it grew, about 13 events a second waking the tokio workers.
  Now a file whose writes keep coming is asked about once (`git check-ignore`), and an ignored one's events are dropped
  as they arrive (`watch/event_loop/ignored.rs`). In the verify container, a log appended to every 100 ms: 14 `git
  status` in 30 s before, none after; the tokio workers' context switches 1,445 → 1,141 (the inotify read itself still
  wakes them, once an event). The sound output's own threads: see Sounds and videos.
- **Ported, a closed tab lets go of its repository (`app/lifecycle.rs`):** `holdRepo` by the tab's state id as it
  opens, `releaseRepo` as it closes or a profile switch clears the strip.
- **Ported, raw bytes (`diff.rs`'s `Contents`):** `blobBytes`' bytes go to the image, PDF and media views as they
  came; base64 stays only for `data:` URLs and forge images, which arrive so. The 16 MB question for those files is
  the core's `tooLarge`, so here too.
- **Ported, File History closes its walk (`history.rs`):** `fileHistoryClose` when it closes, another file's takes its
  place or its tab closes. Its list was drawn row by row (GPUI's `List`) and paged by 200 from the walk already.
- **Fixed by the parity audit (sidebar, title bar, tabs, the git screen):** a submodule row's click only selects it and
  Enter opens it, as its double click does (both toasted "Not in the loaded history"), and its state is in words ("new
  commits", not `newCommits`); no hover eye where hiding does nothing (the trunk, the checked-out branch); Alt+click on a
  branch or tag no longer selects its commit too (a press's stop doesn't keep GPUI's click from coming); PageUp and
  PageDown move by the rows the panel shows less one, not 8, and with ↑ and ↓ reach the sidebar at all (they're bound
  to the graph's actions, which GPUI runs before any key listener, so they moved the graph); a press elsewhere takes the
  keyboard from the sidebar, as a blur does; the menu key and Shift+F10 open the active row's menu under
  it (`menus::is_menu_key` and `menus::open_for_row`, which the graph's menu key uses too). The title bar's double, middle
  and right clicks do what GNOME's `action-*-click-titlebar` say, read at the start and whenever the window comes to the
  front (`chrome::read_title_clicks`), and on macOS a double click does what System Settings says. A press on a tab or a
  group's chip gives the strip the keyboard (`tabs/strip/keys.rs`): ←/→ wrapping, Home and End among the tabs and chips
  without switching, Enter or Space switches to the tab or folds the group, the menu key opens its menu; the ring, by the
  keyboard only, is Chromium's default on a tab (a light line edged in near-black, as `.tab` sets none) and
  `--focus-outline` round a chip's pill. Beside CEF 1.8.1 (`gpui-verify-6/shell`): the trunk's row hovered with no eye,
  a submodule's state and its click's outline, a tab's ring to the pixel. Menus from the menu key were checked by the
  tests only (no menu shows in that headless setup, a right-click's neither). The git screen's Retry is off while its check runs and the screen stays until git answers; then every
  tab reads its repository again, as the web's reload does.
- **Ported, the panel edges by keyboard (`sidebar/actions.rs`'s `edge_key`):** a press on the sidebar's, the details
  panel's or File History's list's edge gives it the keyboard (the last is a Tab stop too, as the web's separator);
  ←/→ 16 px, Home, End, Enter the default; a press elsewhere takes it back. The
  details panel's edge is 4 px and blue hovered or keyboard-focused, as `.panel-resizer`.
- **Ported, the first background fetch waits (`feedback/schedule.rs`):** a just-opened tab's comes 3 s after its first
  graph lands (`FIRST_FETCH_SETTLE`); it came at once on opening.
- **Ported, the Keyboard Shortcuts panel (`shortcuts.rs`):** exactly main's exported list (`ui/src/shortcuts/all.json`,
  `assets/shortcuts.json`), every section and row in its order, keys shown as the bound chords they name. A test
  holds every row to what's bound here with the same keys; that brought Alt+4 (focus the diff), Ctrl+Shift+V
  (Source / Rendered or Table) and Shift+↓/↑ stepping changes outside a field. Every row is bound. The list has Linux's
  keys; on macOS both UIs bind the same few of their own: ⌘[ / ⌘] for Back and Forward, ⌃1…4 for the focus zones, and
  ⌘⌥1/2/3 for the diff's views, as ⌘⇧3 is the system's screenshot.
- **Ported, Back and Forward (`nav.rs`, `ui/src/nav/`):** one history per tab of the MRs/PRs, files in File View,
  commits jumped to (a pasted id, a SHA link, an MR/PR's commit row) and File Histories visited, at most 50; a file of
  the same list in File View and the sidebar's arrow keys through MRs/PRs replace the current place. Alt+←/→, the
  mouse's side buttons (not while a menu or a dialog is open, or a field or the editable working copy has the
  keyboard: the web's go by what's under the pointer, a field or any Monaco, the read-only diff's too; on macOS
  Option+←/→ are the word moves of a read-only diff's or a merge pane's caret once it has one, and ⌘[ / ⌘] still go) and the
  palette's Go back / Go forward step through it; the place left keeps its scroll, its Markdown view and its Blame, and
  one that can't be shown says so and is passed (an MR/PR nothing is known about once loaded: "Couldn't load !12").
- **Ported, text:** a forced push says "Force pushed X with lease (rebased locally)".
- **Fixed by the parity audit, Settings and the shared parts:** a switch outside Settings is a Tab stop (a dialog's,
  Settings' presets and file colours), or a stop of its flyout's ring (Create's Squash and Delete source, the MR
  view's merge options); Space and Enter flip a switch once a press, a held key's repeats don't; a dialog's button the
  keyboard's on wears `.modal-actions`' ring (1 px of the selected text's colour, 2 px off it), which shows on a
  primary one too, where the blue border it had didn't; a resize or a blur hides a tooltip, and a blur that lasts 150
  ms disarms an armed control; a top toast goes below a flyout's title bar it would cover; push's Details is a link
  after the body; an `@user` card says Loading… after 100 ms, not the name; a rendered code block's Copy has its
  tooltip. In Settings: Esc in a preset's or a scope's field puts it back and keeps Settings open; a theme colour that
  isn't one goes back when left; the font list says Listing the fonts… or No matches; Delete selects the preset above,
  New and Duplicate put the cursor in Name; a click anywhere on a scope's row opens or closes it, New scope opens its
  editor, the add strip starts on Add and Esc anywhere in it cancels it; the theme cards, Paste a theme, lanes, grips,
  the floating bar and Edit mode are keyboard stops ("Differences", Settings), and Done gives Edit mode the keyboard
  back.
- **In the core, so here too:** a rebase's HEAD poll every 40 ms sending `refsUpdated` per pick (each reloads the
  graph; one during a read reads once more after it, which a test pins); a HEAD move reading only new commits; push
  to a branch the remote has by name; a CLI commit re-reading status; reads refreshing the index; `merge-tree`
  conflict prediction; the forge's fewer requests.
- **Checked, already here:** a click on deleted lines above line 1 copies them (`removed_lines_at` is by row, not by
  Monaco's zone; a whole-file deletion's test); one tooltip at a time (one `shown`), and the chip stack is a tooltip
  card here, which takes no pointer, so no other tooltip can cover its rows; main and develop first in the sidebar
  (`trunk_ranker`).
- **Doesn't apply:** graph deltas (`since`, `GraphReply`): they cut what crosses the IPC; this build takes the typed
  payload in process (`Api::graph_payload`), and redraws every frame anyway. Monaco's legacy algorithm and model
  cache, typing after a save (Monaco's model), hidden tabs' canvases and PDFs, the message pump, the spare renderer,
  deferred filters and pickers built when opened (React's rendering work).
- **Ported, rendered views wait for Source (`diff/view/data.rs`'s `DiffData::waiting`, `GitVolt::build_source`):** a
  Markdown file's rendered diff and a CSV's or TSV's table diff hold only the two texts; the source diff (aligned, its
  words marked, coloured) is built the first time the source shows (Source picked, or the rendered view or the table
  can't be one), then kept, so a read again builds it at once, as the web's `kept`. Each view keeps its own scroll.

## GitVolt 1.6.3 and main (de85bd2)

What changed beyond 78e6743, `git diff 78e6743..de85bd2`:

- **Ported, a menu row still finding out whether to ask (`ui/menu.rs`, `ui/arm.rs`):** a row whose action holds its menu open (`arm::hold_row`: an integrate's preview, a write's first answer) shows a spinner in its icon's place, and a click or Enter on it runs nothing until `release_row`; it ran the action again before, as the web's did. A menu rebuilt in place (`menu::refresh`) keeps its armed and held rows by id and level, not index, and disarms only when the armed row is gone or greyed. Nothing here calls `menu::refresh` yet, so that half is for when something does; its test shows it.
- **Ported, a Copy link button on the Open MR/PR rows (`forge/menu.rs`):** a merge request's `Open merge request`, a branch's or commit's `Open MR !12` and a commit message's `Open !12` carry a `Copy link` variant (the web address, the usual "Copied" toast); the row still opens it. The menu's own `Copy link | Open` row stays, as the other menus pair a copy with its open.
- **Ported, the owed background fetch (`feedback.rs`, `sync.rs`, `app.rs`):** a background fetch the core skipped as `busy` (a user's change cancels one) runs again once that repo's queue goes idle (`fetch_on_idle`), not an interval later; a minimized window asks when it's back.
- **Ported, the queue chip names what's waiting (`ops.rs`):** `Fetch repo · Rebase waiting`, `… and 2 more waiting`; with several waiting, its tooltip lists them all.
- **Ported, the forge's spinners stop in the background (`ui/spin.rs`):** a running pipeline's, a merging MR's and the merge dot's spinner (`forge_spinner`) stand still once the window has been in the background for a second, and turn again when it's back; with nothing else turning, the spin layer then asks for no frames. The web's other half, the spinners' shared 60-turn keyframes, is about Chromium's main-thread frames; the spin layer here draws its own frames already (`ui/spin.rs`'s header).
- **Doesn't apply:** the busy-page log naming a long-running animation (there's no renderer here); the release and site commits.
- **Checked (`leftovers`):** a fetch that hangs until the flow lets it go, then Delete on an unmerged branch: the row holds with a spinner and the chip says `Fetch held · Delete branch side waiting`; a second click runs nothing; once the fetch is done the row arms in its open menu, and its second click deletes the branch. A running pipeline's spinner took 4.8 % of a core in front, 0.2 % with another window in front, 4.7 % in front again.

## GitVolt 1.6.2 and main (78e6743)

What changed beyond 7776601, `git diff 7776601..78e6743`:

- **Ported, never stuck full screen (`chrome.rs`, `main.rs`):** a title bar double click, the maximize button and a double click on the Combined tab strip take a full screen window out of full screen instead of maximizing (`toggle_maximize`, the web's `toggleMaximizeOf`; not on macOS), and a drag from the title bar leaves full screen before the move. The window never opens as all of a monitor: a saved size that covers one is 90 % of it (`fit_size`, `window_state.rs`'s, with its tests), and a full screen window's size isn't saved as its normal one.
- **Doesn't apply, `_GTK_FRAME_EXTENTS`:** mutter's "legacy fullscreen" takes an *undecorated* X11 window that asks for exactly a monitor's rect. On X11 this build always has the window manager's own frame (`WindowChrome::at_start`: the custom title bar is Wayland's, macOS' and Windows'), which mutter never takes.
- **Doesn't apply:** the IPC header leak (#27) is in the CEF runtime's custom-scheme handler; there's no IPC here. `whatsNew.ts` became `whatsNewStore.ts` (a case clash on macOS and Windows); `whats_new.rs` names the new file. The release and site commits.

## GitVolt 1.6.1 and main (7776601)

What the web UI gained beyond 50ddc69, `git diff 50ddc69..7776601 -- ui/`:

- **Ported, Clone (`open.rs`):** a destination may be a Windows absolute path (`C:\…`, `C:/…`, `\\server\share`, not a drive-relative `C:foo`), a source only on Windows (`isAbsolutePath`), with the web's tests.
- **Ported, Activity (`ops.rs`):** an update of the last line's progress phase (`Counting objects:  50% (22/44)`, also after `remote: `) replaces it, so an op's output keeps each phase's last state.
- **Ported, emoji completion everywhere (`ui/input.rs`, `md/complete.rs`):** a `:` opens it in the commit summary and description (the WIP box, the rebase editor's message, the HEAD message editor) as well as the Markdown fields, a bare `:` too. The gitmojis whose code matches come first with their meaning (`assets/gitmojis.json.gz`, which `generate.mjs` now writes from the `gitmojis` package, MIT), then gemoji's, up to 100 in a list that scrolls. A pick inserts the emoji itself in a commit message and the `:shortcode:` in Markdown, as one edit Ctrl+Z takes back. The popup sits under the colon (under the caret when the colon has scrolled out of a field), kept on screen with at least about four rows; ↑ and ↓ scroll the active row into view, the pointer picks a row only when it moves, it closes while the field hasn't the keyboard, a paste doesn't open it, and an input method's Enter is the composition's. It's the input's own now (`emoji_completion`): the Markdown field keeps `@` mentions only. The Keyboard Shortcuts panel lists it.
- **Ported, What's new (`whats_new.rs`):** the first start of a newer version (`lastRunVersion`, this build's own settings) puts "Updated to GitVolt … — see what's new" in the bell, unread; it opens the notes of every version since the last one, newest first, each under its version and day; Help › What's new shows them again. CHANGELOG.md is built in (`include_str!`) and parsed as `changelog.ts` does, with its tests. The version headings scroll with the notes, where the web's stay at the panel's top.
- **Ported, updates in one click (`updates.rs`):** Install and restart downloads, waits for the download, installs and restarts, each step on the last one's success, carrying on with the dialog closed; unsaved edits ask before it starts and again before the restart only for edits made since (`unsaved_keys`). The dialog follows the state live (progress, Installing…, Restarting…, a failure's Try again, a manual install's command with Copy and the package manager's own output), says what the install will do per install kind (`AppInfo`'s `installKind`; a build from source points to the release page), and renders the notes of every version since this one as Markdown (they were plain text here). The pill opens the dialog in every state; Help › Check for updates opens it over About when it finds an update. `GITVOLT_FAKE_UPDATE` fakes a `.deb` install, so a flow sees the whole dialog. About's update line says a check that failed, in orange. Arch asks how GitVolt was installed (pacman, or an AUR helper's commands with Copy).
- **Doesn't apply:** busy-page diagnostics, a detector of the renderer's animation-frame loops, long frames and CSS animations: there's no renderer here. The site and release commits.
- **Checked (`leftovers`):** a start after 1.5.0's settings puts the unread notice in the bell, stores 1.6.1, and the notice opens What's new; `:bu` in the summary lists the gitmojis first, Enter puts 🐛 in, Ctrl+Z takes it back, Esc closes the popup; Install and restart on an installed update asks about unsaved edits, and stays when that's cancelled.

## GitVolt 1.6.0

What 1.6.0 adds beyond main at 55263b6, `git diff 55263b6..v1.6.0`:

- **Ported, main's 50ddc69:** an action key in the rebase editor moves on to the row after the last selected one, unless it opened a message.
- **Ported:** a file's Discard runs once until its answer (`discardOnce`), its row with a spinner in its Discard's place and its Stage and menu rows waiting; Discard unstaged one at a time.
- **In the core, so here too:** git started without a fork, the quicker one-file discard, the first account's keyring name.

## The diff's tints, against Monaco

Compared on one fixture (a word changed, lines removed and added whole, a block of unequal sides) in Inline, Split and Hunk, sampled pixel by pixel, the CEF 1.5.0 package beside this build. A line removed or added whole tints its row, but inline a removed line's tint ends with its text; a paired line with no words of its own changed stays plain; the old numbers' strip keeps the removed tint beside an added line. What differs still: Split puts a block's hatch after its lines where Monaco may put it between them. (A block of unequal sides then paired its lines by shared words; its marks are now Monaco's own character diff: "Differences from the web UI", the diff's lines.) Nothing marks the caret in the strip beside the ruler, where Monaco has a tick.

## The editors' keys, against Monaco

Gesture by gesture, against Monaco 0.57 as GitVolt configured it (`ui/src/diff/options.ts`, `conflicts/editors.ts`: the default `wordSeparators` `` `~!@#$%^&*()-=+[{]}\|;:'",.<>/? ``, no word segmenter, Monaco's defaults for `emptySelectionClipboard` and `selectionClipboard` (both on), `editor.api` alone, so no language rules: no closing brackets, Enter keeps the indent) and the web's key router ahead of it (`ui/src/ui/keys.ts`, `ui/src/app/shortcuts.ts`). Before, the diff's editor and the merge tool's output took a field's keys (Chromium's), the read-only sides had no caret at all, and the merge tool's panes a caret with the plain arrows. Now the three move by one port of Monaco's moves (`diff/motion.rs`), pinned to Monaco's own code at 186 places in fictional lines (`assets/monaco-keys.mjs` writes `diff/testdata/monaco-keys.json`); the editor has its own key context and bindings (`diff/edit/keys.rs`), the read-only caret its own module (`diff/view/caret.rs`), each checked by a test in a window (`diff/view/keys_tests.rs`, `merge/tests.rs`).

| Gesture | Monaco, as GitVolt had it | GPUI before | Now |
| --- | --- | --- | --- |
| ←/→ | a grapheme; with a selection, to its start or end; over a line's end | the editor: so; a read-only side: nothing; a pane: a code point | Monaco's, everywhere |
| ↑/↓ | a line, at the column drawn (a tab to its stop); with a selection, from its start or end; past the first or last line, the text's start or end | the editor: by byte; a read-only side: scrolled a line; a pane: by byte | Monaco's; a read-only side moves its caret, the view only following it |
| Shift+arrows | select | the editor: so; a read-only side and a pane: Shift+↑/↓ went to the next change (the web's `changeKeys.ts` leaves them to the editor) | select |
| Ctrl+←/→ (Alt on macOS) | `cursorWordLeft`, `cursorWordEndRight`: a run of separators is a word, a lone one between word characters is skipped | the editor: Chromium's words (letters, digits, `_`); the others: nothing | Monaco's |
| Ctrl+Backspace/Delete | to the word's start or end; two or more spaces before the caret, or any after it, go alone; at a line's end, the break and the next line's indent | Chromium's | Monaco's |
| Backspace | a code point (an accent after its letter alone), an emoji with its modifiers; in a line's indent, back to the previous stop of the file's step (`useTabStops`) | a grapheme | Monaco's |
| Home, End (+Shift) | Home to the first non-blank character, then the line's start | Home to the start; a read-only side: nothing | Monaco's |
| Ctrl+Home/End (+Shift; Cmd+↑/↓ on macOS) | the text's ends | the editor: so | everywhere |
| PageUp/PageDown (+Shift) | the caret by the lines shown less two, the view after it | the editor: nothing; a read-only side: scrolled a page; a pane: a page, no Shift | Monaco's |
| Ctrl+↑/↓ | the view a line, the caret stays | nothing | Monaco's |
| Alt+PageUp/PageDown (Cmd on macOS) | the view a page (the lines shown less two), the caret stays | nothing | Monaco's, in the editor, a read-only side and a pane |
| macOS: Ctrl+A/E (+Shift), Ctrl+B/F/P/N, Ctrl+H, Ctrl+D | the line's start or end, the arrows, Backspace, Delete (Cmd+A selects all, Cmd+C copies) | Ctrl+A selected the whole diff, Ctrl+C copied, the others nothing | Monaco's in the editor (`bind_keys_on`), a read-only side and a pane (`text_key`, one table for both), tested as on macOS; Copy and Select all are Cmd's (`app::bind_keys_on`) |
| Ctrl+A | that editor's text | so; Split took the new side always | the side the caret's on |
| Ctrl+C, Ctrl+X, nothing selected | the caret's line and its break; Cut takes it out | nothing | Monaco's, the read-only sides' Copy too |
| Ctrl+V of such a line | above the caret's line, the caret staying on its text (`pasteOnNewLine`, by the copy's text as Monaco's in-memory record) | at the caret | Monaco's |
| A copy of text with tabs | the file's tabs | spaces (the drawn text), in the editor too | the tabs |
| Ctrl+Z, Ctrl+Y, Ctrl+Shift+Z | undo, redo | so | so |
| Tab, Shift+Tab | nothing selected: spaces to the next stop of the file's guessed step (`detectIndentation`, kept by `modelTabOptions`), or a tab; a blank line first gets one indent; a selection within a line is replaced by them; over lines, each line's indent to the next or the stop before (`ShiftCommand`), empty lines left, the whole lines still selected | four spaces or a tab at the caret; Shift+Tab nothing | Monaco's |
| Enter | a break and the line's indent up to the caret, in the file's tabs or spaces | a bare break | Monaco's |
| Ctrl+Enter, Ctrl+Shift+Enter | a line below or above, with the indent of the line it follows | below without the indent; above nothing | Monaco's |
| Alt+↑/↓, Shift+Alt+↑/↓ | the selection's lines moved, or copied | nothing | Monaco's |
| Ctrl+L | the editor: `expandLineSelection`, a line more each time; a read-only side: the app's Fetch all (it yields to typing only) | the editor: nothing | Monaco's in the editor; Fetch all in the others, as before |
| Ctrl+Shift+K | the editor: delete the lines; any editor: never Push (`isTypingOrEditor`), nor Pull (Ctrl+Shift+L) or Go to the clipboard (Ctrl+V) | the editor: nothing; a read-only side: Push | the editor deletes; in a read-only side or a pane those three do nothing |
| Double click | the word touching the pointer, a run of separators it's in, or the space between words | Chromium's word | Monaco's |
| Triple click | the line through the next one's start, its break selected | the line's text | Monaco's |
| A drag after either | by words (to the start or end of the one the pointer's inside) or by lines, the clicked one kept | the diff: so since 7a321ae7, untested; a pane or the merge output: a character at a time | Monaco's everywhere, tested |
| Shift+click, middle click (Linux), Shift+wheel, a drag past the edge | extend; paste the primary selection where editable; across; the text comes to the pointer | so | so; the drag tested |
| Removed lines in Inline, Hunk's hidden stretches, File View's folds | not lines (zones, hidden): the caret steps over them | | a read-only caret steps over them |
| Split | each side its own caret; the keys the one pressed | | the keys move the side pressed |
| Typing, Backspace and Delete in a read-only side | nothing changes; "Cannot edit in read-only editor" by the caret, for 3 s or until the caret, a key or the wheel moves on | nothing | Monaco's, under the caret's line, tested |

Left, and why: Up, Down, Home and End in wrapped text go by the file's line, not the drawn one ("Differences from the web UI", Editing). The editor's caret going into a folded or hidden stretch opens it, where Monaco's steps over it. The indent step is guessed more simply than Monaco's `guessIndentation` (the commonest step between lines, without its alignment rules), and a wide character is one column to ↑ and ↓ where Monaco counts two. An Enter's indent stays on a line the caret leaves blank (Monaco's `trimAutoWhitespace` takes it away). A read-only side's Copy of a line past 10,000 characters takes the 10,000 drawn; the editor's takes the whole. In Inline a press on a removed line still selects it and puts the caret there, where Monaco's zone has none. Esc stays the app's (it closes the file) with a selection too, as the web's `useAppEscape` took it ahead of Monaco. The Keyboard Shortcuts panel doesn't list these, as the web's doesn't list Monaco's. Not in scope: multiple cursors (Ctrl+D, Alt+click, Ctrl+Alt+↑/↓, Ctrl+Shift+L, and the column selection of Shift+Alt+drag and a middle-button drag), folding beyond File View's, suggestions, and Monaco's command palette (F1).

## GitVolt 1.5.0 and main (55263b6)

What the web UI gained since the port's base (261a31a), hunk by hunk of `git diff 261a31a..55263b6`:

- **Ported, Title bar (`src/chrome.rs`, `settings/pages.rs`):** Settings › Appearance › Title bar: Separate, Combined, System, above Fonts, its bullet description, Restart GitVolt under it once the choice isn't what the window was built with, in a line that keeps its space, ↺, and an X11 session's fixed System with its note. Combined: no title bar row, the space before ☰ (gone maximized), 28 px buttons, tabs at a smaller minimum, 48 px before the bell the strip never covers, the window buttons in the tab bar, a double click on the strip that's a title bar's. The restart is the core's `relaunchApp`, for real: `main.rs` wires an updater with no source of releases (`NoReleases`), as every unpackaged build does, so nothing's ever asked of a host; a scripted run has none, and says to start it again yourself.
- **Ported, button groups:** Density and Title bar as joined buttons (`frame::choice_group`), one Tab stop, the arrows wrapping, Home, End, Space, Enter, the ring by the keyboard only.
- **Ported, Restart asks:** `confirm_discard_unsaved`, the web's "Discard unsaved changes?" with Discard edits arming, before the update dialog's Restart and the Title bar's, the dialog staying if it's cancelled; settings, tabs, drafts and sizes saved first. Closing the window now asks the same one question, as the web's does, where it used to walk the dirty tabs with a Save.
- **Ported, buttons that move the window:** Open repository, the bell, Settings and the window's own (those hadn't had it): a press that moves past 4 px moves the window, a click presses. The bell opens on the click, and a second click closes it, as there. The title bar and the strip's empty space wait for the same 4 px now.
- **Ported, main:** several accounts on a host, by id: the default marked, the same user's token updating theirs with its notice, Replace token naming the user and refusing another's, Remove saying what else changes, the form's line that keeps its place, `accountChoice.ts`'s functions with its tests, Settings › Repository › Forge account where it's a choice, a repository's account as who the views act as (`me`, Assign to me). The rest is the core's. Keyring: the first account keeps its entry's name, under this build's own service.
- **Checked, main's two fixes:** Split's first change: Monaco's two editors drifted; here both sides are one list of rows with one scroll, so it can't, and a test pins it on the e2e's file shape. The find widget's buttons: a tooltip here takes no pointer, so it can't cover them; a flow rests on Next and Close until the tooltip shows and then presses.
- **Doesn't apply:** the web's Tauri-side `traffic_lights` and its display notification (the native app has its own macOS slot, `chrome.rs` `lights_slot`) and Windows' relaunch (the core's), `win-titlebar.ps1`, the demo's files. GNOME's button layout isn't read here: the window buttons stay on the right.
- **Not ported, the window coming back on screen when a monitor goes:** GPUI's window has `resize` but no way to set its position, on any platform here (the user's drag moves it, `start_window_move`), and on Wayland a client can't anyway. It's the compositor's, as the position has been all along.
- **Found while comparing, and fixed:** a graph of few lanes was 44 px wide where the web's `autoGraphWidth` keeps 64, and a chosen width wasn't clamped to the lanes; Alt+click on a sidebar folder folded it instead of hiding what's under it, and a hidden folder's row wasn't marked; an armed control's caption squeezed to a letter a line; Esc in Settings lost the keyboard after a removal; with the system's title bar the body still left room for the row it hasn't.

## What the slice has

Title bar with window buttons and resize edges, repository tabs you can drag along the strip, the
toolbar, the sidebar's panels (filter, sort, collapse, dividers, width, the narrow strip, hover cards),
the graph table (columns that resize, hide and are remembered, chips with `+N`, the WIP row, the collapse
zone and its shade, Load older commits, the dim on resting on a branch's chip), avatars, the status bar,
reloads on the core's events, and every theme. Sizes and colours are the web UI's, read from its
CSS and from the running app.

The shared UI every later feature builds on is in `crates/gitvolt-gpui/src/ui` (its README says how to
use it): text fields and textareas with IME, tooltips and hover cards, context and dropdown menus, arming in
place, popovers, dialogs, select, switch, checkbox and keycaps, toasts and banners. One table of commands
(`src/commands.rs`) drives the shortcuts, the hamburger and the command palette, which ranks as `fuzzysort`
does; `/`, `@` and `>` work. Ctrl+V goes to the commit, file or branch the clipboard names, and Ctrl+F finds in
the graph or an open file. Right-click menus are there on graph rows, chips, the header, the sidebar, tabs, the
tab bar, file rows and a diff's text, with the web UI's rows and tooltips; Copy, Compare, Open in, File history,
Show in graph and the like work, and every row that needs a write or a dialog holds its place, disabled.

Spell check (`src/spell.rs`, `ui/input/spelling.rs`) is the CEF build's: English (US) only, offline, from Chromium's own
en_US dictionary, the files its `.bdic` is made from (`assets/dictionaries/`, built into the binary; docs/licensing.md),
so the same words pass, read by spellbook (helix-editor's Hunspell in Rust). A field has it when the web UI's has
`spellCheck` on, as Chromium's default for a text field is, and not where the web turns it off (names, refs, paths,
URLs, hosts, tokens, colours, the find box, prompts): the commit summary and description (the WIP's, the HEAD message
editor's, a rebase's reword), every Markdown field (comments, replies, MR descriptions, review notes), the MR title and
review message, a tag's message, the tab, group and profile names, a rebase's new-branch chip, the palette, the
sidebar's, files' and shortcuts' filters, the command log's filter, the emoji search and the image zoom box. Monaco's
fields (the diff's editor) aren't checked, as in CEF. A misspelled word gets Chromium's red wave (measured on 1.8.1 at
120 %: 7 device pixels a wave, 3 high, its middle 3 below the baseline, its line 1.5 wide), once it's finished: the word being typed isn't marked
until the caret leaves it or the field the keyboard. A right-click selects the word, as Chromium does, and opens the
field's menu: the word's suggestions (5 at most, Chromium's `kMaxSuggestions`), Add to dictionary, then Cut, Copy, Paste
and Select all; a suggestion replaces the word in one undo step. The user's words are a plain list,
`custom-dictionary.txt` in the config folder, matched exactly as Chromium's are; at the first check of a run, the words
added in the CEF build come over: each of its profiles' `Custom Dictionary.txt` (`<cache folder>/com.gitvolt.desktop/cef/
Default/` and `Profile-<id>/`, as Tauri's cache folder is on each system: `~/.cache`, `~/Library/Caches`, `%LOCALAPPDATA%`)
whose MD5 changed since the last time (`dictionary-imports.txt`) is merged in, its checksum line checked as Chromium
does and its `.backup` read when it doesn't match; the CEF profile is never written to. The dictionary loads the first
time a field with spell check draws, off the UI thread (11 ms and 3 MB of memory, in a release build); until then nothing is marked. A field checks only
its lines on screen, and again only after an edit, a scroll or a change to the user's words, each line's result kept by
its text, so a keystroke re-checks its own line (0.38 ms a keystroke, 0.61 ms at worst, at the end of a 3,181-line description with 40 lines on screen; a suggestion takes 7-15 ms); an idle field does nothing.

The details panel has a commit's ids, every parent as a link, its author and message, and its files, by
path (with Sort by status) or as a tree, with "View all files", its filter row and its ruler, and the arrows and
Left, Right, Enter, Space, Home, End and the page keys once the list has the keyboard. Up and Down move
the area last clicked in: the graph, the file list, the history's list or the diff.

The diff has Inline, Split and Hunk, File View, word-level marks, the overview ruler, indent guides,
"ignore whitespace", the next and previous change (F7), selecting and copying text, word wrap, folds
and File View's minimap. It colours with a TextMate tokenizer on Oniguruma, `vscode-textmate`'s algorithm
with injections, and Shiki's grammars and themes. Against Shiki on real files of this repository (Rust,
TypeScript, TSX, CSS, Markdown, TOML, JSON, YAML, Python, about 392,000 characters), not one character's
colour differs; the test's samples cover 34 languages, 21 of them for their injections.

File History and Blame open from the toolbar, Ctrl+Shift+H and Ctrl+Shift+B, in the graph's place: the
commits, paged, File | Changes over the file at a commit or its diff, the resizable list, and the blame
gutter whose groups pick their commit (Alt: in the graph). A binary shows in the hex view (16 or 8 bytes
a row, changed bytes by position, the bar's marks); an image in Side-by-side, Swipe, Onion skin or
Difference with zoom, pan, Match sizes, the backgrounds and its Hex or Source toggle. "Open in" lists
every opener, as the app's `Api` wires them. While it's open, a file opened from the file list, the palette or a
link opens in it; one with no history (new in the working tree) opens over it, and closing that file shows File
History again, as it was (`DiffState::history_under`).

## What writes

`main` wires the `Api` as the app does: the login shell's environment, askpass, and a data folder of its
own (`gitvolt-gpui`, beside the CEF app's, never shared), or GitVolt's own in a package build ("Packages and updates"). Requests are built as `ui/src/api/client.ts` builds
them and go through `src/write.rs`, the port of `runWrite`: a question the core answers with arms where the
action started and sends again, an error toasts, the answer updates the journal, the staging state and the lists.

- **The WIP panel:** its header and discard, View all files, Path and Tree, the filter, Conflicted, Unstaged and
  Staged with their resizer, stage, unstage and discard of a file, a folder or everything, staging's own Undo and
  Redo, per-worktree drafts (the WIP row's input and the commit box are one text, kept in `drafts.json`), the commit
  box with Amend, the identity line and Ctrl+Enter, the operation box (status, Continue, Skip, Abort, each stop's
  message once, a merge's message added to the draft and taken back on Abort), and Mark resolved.
- **The diff:** hunk rows with Stage, Unstage and Discard, the line button in the gutter, staging a selection,
  the working copy edited in place (Inline and File View), Save, Stale and the unsaved-edits question on leaving a
  file or closing the window.
- **The toolbar:** Undo and Redo with their history menu, Fetch or the chosen Pull, Push (force with lease, the
  upstream panel, a rejection's choice), Branch, Stash, Pop, the WIP button, split buttons' hold and
  press-drag-release.
- **Feedback:** the core's op events, the action queue with Resume and Clear, spinners only while working, running
  marks on chips and sidebar rows, the activity log, Debug's command list, the bell, the status bar's items, background
  fetch on the settings' interval, refs events reloading, banners with their actions.
- **Credentials:** the askpass modal (one at a time, a password's characters as stars), the switch-to-SSH offer, a
  background fetch's "authentication required" in the status bar.
- **Branches, tags, commits:** checkout (with a chip's double click, the sidebar's, diverged and autostash questions),
  create, rename, delete with its remote, merge, rebase, fast-forward, cherry-pick, revert, reset, set upstream, tag
  create, delete and push, a branch dragged onto a chip, and the real Fast-forward, Merge and Rebase rows.
- **Managing:** add and remove a remote, Copy URL, create, remove and switch a worktree, Create file, a submodule's update.
- **The merge tool (`src/merge/`):** a conflicted WIP file opens it in the diff's place: Current and Incoming over the output, each with its hunk
  column, line numbers, the hovered line's take or drop button, each side's own changes tinted, and a strip like the diff's overview ruler (its conflicts
  left, its changes right, the view over them; a press jumps there, as Monaco's scrollbar with `scrollByPage` off); the three scroll level by their lines'
  correspondence (`merge/align.rs`, Monaco's merge editor's `ScrollSynchronizer`); ticks by hunk, by line (Space, Shift+Space for the hunk) and by side;
  the output edited by hand, its regions tracked as Monaco tracks them, a tick an undoable edit that takes the ticks back too; F7 and the arrows;
  Ctrl+S or Save and mark resolved, arming for what's left unresolved; a stale save's Reload from disk or Overwrite; a file deleted on disk; binary,
  delete/modify and other non-text conflicts' buttons; a conflicted row's Take current, Take incoming, Mark resolved and a folder's; moving to the next
  conflicted file when one's resolved, however it was; the unsaved-work question on leaving, closing a tab or the window.
- **Interactive rebase (`src/irebase/`):** the editor in the graph's place with the sidebar away and the selected row in the details panel: pick, reword,
  squash, fixup, drop, edit by the dropdown or the keys, Ctrl+arrows and dragging a row or a selection, the message edited in place, predicted conflicts,
  chips dragged to a row, added, struck out and reverted, Undo and Redo of the plan, Reset, Reload after RefMoved, Start. From a branch's menu, a dropped
  chip's menu, "after this commit", Drop commit and the palette. An Edit stop in the box: commit in pieces, Continue under it, what Abort keeps. Each stop
  selects the WIP row once, and an operation that ended outside GitVolt settles its paused entry.

- **Selecting graph rows (`src/selection.rs`):** a press selects, Ctrl toggles, Shift and Shift+arrows take a range from the anchor. Two rows are a compare (with the
  swap, the two sides' rows and View all files on its TO), a commit and a WIP row compare it with that tree, three or more are the multi-selection summary. A right-click
  inside one has the selection's menu: Squash N commits, Squash N commits interactively…, Cherry-pick N commits, Revert N commits, Interactive rebase from here. Picks
  follow their commits across a reload; a reload keeps what's on screen where it was. Home, End, the page keys, → and Enter on the first file, the menu key.
- **The graph's rows:** a body's first line after the summary, the SHA that copies itself ("Copied"), the branch's dimmed chip on a hovered or selected row and the branch focus by its
  membership (`branchMembership`), the avatar at Author's minimum (a stash's too), another worktree's WIP row taking a double click; a press beside the chips doesn't select.
  The WIP row's draft spans Message, Author and Date. The date's other form on hover, the relative one under absolute dates. A packed merge, drawn as a commit, has
  the commit's tooltip. ↓ on the last row of a truncated graph takes the keyboard to Load older commits (ringed), Enter or Space there loads, ↑ goes back.
- **Chips (`table/chips.rs`):** a detached HEAD beside other chips is its icons alone, its tooltip `HEAD (detached at 1a2b3c4)`; another worktree's detached HEAD
  is named by its folder with the tree icon (the open one's `(detached)`), its tooltip its path and commit, and a double click makes that worktree the tab's, as it does
  on a branch checked out in another worktree. A tag's icon is filled when it's annotated; its tooltip is the web's card (message, tagger and date, or
  "Lightweight tag" and the commit); its sources are the laptop when no known remote has it here and each remote that has it, in orange at another commit.
  An action's spinner takes the check's or the first source icon's place. A branch drag fades its chip, outlines the local branch under it (a stack's row
  too), scrolls the rows when held at their edge, and doesn't start with Ctrl, Shift or Super held. Paste-to-go finds a hash in any tab with a graph, the
  active one first, and an absolute path in the deepest worktree holding it among the tabs.
- **The commit's panel:** the split between it and its files (dragged, double-click resets, in `layout.json`), ids that copy, the committer's row, the author's own date.
- **The Open Repository screen (`src/open.rs`):** an Open tab, with no tab open or from Ctrl+O, the folder button, a double click on the tab strip: the default-directory banner,
  Recent (pinned, removed, filtered, in the profile and the palette), Open directory…, Clone (the destination following the URL, progress, Cancel, its errors), Your repos
  (directories added and removed, refreshed, A–Z or newest, one list or grouped). What's opened or cloned takes the Open tab's place; one that fails says so on the screen.
- **Inline creation and pickers:** Create branch here, the toolbar's Branch and Create tag here are `src/inline.rs`'s field over the row's chips, with its hint or error floating
  below, Ctrl+Enter for create only, an annotated tag's message under it. Rename has it too, in the branch's sidebar row or over its commit's chips, whichever it was asked on. Where there's no row (the commit isn't
  loaded, a file is over the graph, Branch / Tag is hidden) it's in `ui/modal/panel.rs`'s panel. The box stays until its write is done, and says why one failed. `ui::picker` is `RefPicker`: the toolbar's branch list with its order
  toggle, Set upstream (a branch the next push creates is typed in its search box), the header's pin. The push panel drops from the button. Add remote takes the URL first and the name follows its owner. Create file's inline field, the palette's too, sits on top of
  its list, a folder prefilled, and the new file opens in File View. Create worktree has Browse… and Open in a new tab; Remove worktree has With branch; "checked out elsewhere" its links.
- **Git LFS (`src/lfs.rs`):** a file row's mark, Track and Stop tracking, LFS: Pull and Fetch, the status bar's "isn't installed", a diff's "not downloaded" with Download and Show pointer.
- **Git flow (`src/gitflow.rs`):** the Git Flow panel, Set up and its settings, Start with its kinds, Finish with its tag and message, a conflicting merge's toast and its Merge action.
- **Submodules (`src/submodules.rs`):** Add, Update, Sync URLs, Open in a tab (the palette's list, the panel's double click, a file row), Initialise, Remove, the panel's menu and +.
- **Stacks (`src/stacks.rs`):** detection as `detect.ts`, Push stack bottom first with its one toast, Rebase stack onto its base with its armed row and what it says stays behind.
- **Branch presets and Hide (`src/presets.rs`):** the button beside the sidebar's filter with its cycle and menu; what a graph read carries (`view`, and the `pin`); Hide and Show of a branch,
  tag or folder from the menus, the sidebar's eye and Alt+click, on a built-in in the repository's Custom; the ⋮ rows, fold and hidden marks, the reveal panel with Expand in graph, Collapse branch, Fold merged branch,
  the hidden list with Show and Show all; the pin's picker.
- **File colours (`src/filecolours.rs`):** the patterns compiled by hand as `glob.ts` does, the rows' tints by `rowTint`, the menus' Scope line and Colour rows.
- **The Fork trunk notice** above Commit, with Create branch… and Dismiss.

- **Themes (`src/theme.rs`):** the ten built-ins, from `assets/themes.json`, which `assets/generate.mjs` writes from `themes.ts`; `derive` and `customThemeDef` ported, golden-tested on a custom theme per base; each editor theme's tokens and Monaco's colours in `assets/editor-themes/`, against Shiki on ten samples per theme. Every `theme::x()` reads the UI thread's palette, cheaper than the `rgb` conversion it replaced; a switch swaps it and refreshes, and an open file or merge tool is read and coloured again, keeping unsaved typing. The saved theme applies before the first frame. Lanes and their text, file tints and Chromium's range colours follow the theme.
- **Settings (`src/settings/`):** the overlay, its nav and search with marks, deep links with the flash, Reset all and ↺, all the pages but Accounts' content. The theme page has the cards, the strip (rename, Copy as JSON, Export file…, Delete arming), Paste a theme and Ctrl+V, the lanes dragged or changed, every colour with its picker (`ui/colour.rs`, OKLCH, previewing on the app), All colours and the floating Edit mode. The font picker lists the installed families, previews beside it, and takes a custom list. Branch presets (`presets/settings_page.rs`) has the list with its ticks and drags, rules with live counts, picks, options, sharing and Edit presets… in the button's menu. File colours (`filecolours/settings_page.rs`) has scopes, chips, tints, Start collapsed (which a tree now honours), counts, try a path, share and copy from another repository.
- **What the rows do (`settings/effects.rs`, `metrics.rs`):** density (row, chip, lane, file row and panel bar sizes), UI font, editor font, size, line height, ligatures, tab width, whitespace, minimap; commit limit; date format and relative dates, drawn again only while on and when one on screen changes its text (`relativeClock.ts`), nothing while the window is hidden; avatars asked again; fetch interval applied live, off, the first fetch at once when it's due, a tick missed while hidden replayed on coming back; Open in's default from the repository's or the profile's editor, a custom command checked by the core; hosts, trunk, pin.
- **Profiles (`src/tabs.rs`):** the switcher, New, Edit, Delete arming in its submenu; switching asks about unsaved work, closes the tabs and brings up the other profile's. Sidebar and details widths, sidebar panels and each repository's columns live in the profile; the chosen Pull in the settings. As in the web UI, drafts, merge drafts, the WIP split and the details split stay beside the app (`drafts.json`, `layout.json`), per machine, not per profile.
- **Tabs and window:** a tab's id is the core's repository id with the tab's number above it (`app::core_repo`), so several tabs can show one repository, each its worktree: Open in a new tab and Go to its tab from Create worktree, the checked-out-elsewhere toast, the sidebar's and WIP's menus. Tabs, the active one, closed tabs and names persist and come back at the start. Tab groups: chips, folding, the chip's hover list, colours, names, New tab in group, Save and close, Ungroup, Delete arming, saved groups in the tab bar's menu. A dragged tab's preview and slide, into and out of groups, are `src/tabs/strip/`, the port of `useTabDrag`. The window's size and maximized state are kept. Zoom scales through the platform (`src/zoom.rs`): Ctrl+=, Ctrl+-, Ctrl+0 and the status bar's menu, sharp as a browser's, and at once while running (`zoom::apply` has GPUI's window read its scale and size again); over an open file they change its text size. A later launch hands its path to the running one (`gitvolt_core::instance`). Settings › Appearance › Title bar is read at the start.
- **Keyboard Shortcuts (`src/shortcuts.rs`):** the panel and Settings › Keyboard, from the command table and the web UI's hints, the rebase editor's bare keys included. The web UI has no rebinding, so neither has this.
- **Debug:** Requests from the core's log, Actions as commands run, Copy diagnostics. **Git check:** the blocking screen when git is missing or too old. **Update pill and dialog (`src/updates.rs`):** every state, on the core's `UpdateState`.

## Markdown, PDFs, sounds, videos and fonts

Markdown (`src/md/`) is pulldown-cmark into a tree of its own, the web's plugins (GFM autolinks, GitLab image sizes, emoji, references, slugs, front matter), then its own HTML tree builder and sanitizer with the tables of `sanitize.ts`, boxes, and a layout that follows Chromium's: margins collapsing, half-leading, whole-pixel advances, UAX #14 breaks, table auto-layout. Off the UI thread up to the boxes; lazily by top-level block after that; a selection, links, images with the same consent and rules as the web, `details`, Tab and Enter on what's focusable. File View and Diff View have the Source and Rendered toggle, inline and split with its ruler, and Previous/Next change and F7. The field (`field.rs`) is Write and Preview with its toolbar and completions; the lightbox (`lightbox.rs`) is the web's keys and wheel. A repository's Markdown is untrusted: every loop over its text is bounded, and the tests pin each one (`ast.rs`, `frontmatter.rs`, `safe.rs`, `layout.rs`).

**What reads a PDF or draws a diagram runs in a process of its own** (`src/worker.rs`), this same binary with `--render-worker`, as pdf.js has a Web Worker: `hayro` and `mermaid-rs-renderer` take a repository's bytes and can't be bounded from outside except this way. The worker has a 3 GB address space and no core dump, and a request past its time (20 s for a page, 10 s for a diagram) kills it; the view then says so. Since 2.0 it is also confined as a video's worker is (`worker/confine.rs` on Linux: killed with the app, `no_new_privs`, Landlock), every worker being started from one thread that lasts as long as the app (the kernel's parent-death signal follows the thread that started a process, and the tokio pool's threads retire), and an answer larger than its request can need (a page: one canvas of RGBA; a diagram's SVG: 32 MB) is refused by its length and kills the worker, where any up to 1 GB was read before. A flate-of-flate PDF unpacking to 8 GB took the worker to 2.1 GB and failed it, and the app kept running. A document's worker goes with it, and exits when its pipe closes.

- **PDF (`src/pdf.rs`):** pages, Fit width and the slider's ladder, Ctrl+wheel and a double click for 100%, the keys Ctrl+= Ctrl+- Ctrl+0 (the Keyboard Shortcuts panel lists them), Page N, Hex, Old and New side by side in step page by page, only the pages near the view drawn, each page within pdf.js's 16 megapixels. On generated files (embedded fonts, a gradient, a clip, dashes, a JPEG, half alpha, Multiply, rotated, landscape and small pages, an owner-password file, 300 pages) `hayro` matched pdf.js to the eye in every image compared.
- **Mermaid (`src/md/mermaid.rs`):** `mermaid-rs-renderer` drew all eight kinds tried (flowchart, sequence, class, state, ER, gantt, pie, gitGraph) correctly, in the web's dark or default colours. It's drawn from a picture of its SVG, so nothing in it can run or load; a label can't add markup (a test pins it). A `.mmd` file shows its source, as the web's.
- **Sounds and videos (`src/media.rs`, `src/audio.rs`):** a sound plays in the pane (rodio on cpal and ALSA, Symphonia's decoders: WAV, FLAC, MP3, Ogg Vorbis), one at a time, with Play/Pause, its time and a bar that seeks; the output is open only while a sound plays and for 3 s after (`GRACE`), so nothing runs while nothing plays: paused that long, it closes with its place kept, and Resume opens it again there; a seek meanwhile only moves the place. It stayed open after the first Play before, and cpal's ALSA thread and PipeWire's data loop woke hundreds of times a second, playing silence, for as long as the app ran. A video plays in its pane through libmpv, mpv's library, when the system has it installed (`media/mpv.rs`, `media/video.rs`), in a worker process of its own (below): loaded there at run time with `libloading` (no link-time dependency; our own thin binding, as the crates.io ones are LGPL); whether there is one is asked of a worker when a video is about to show. Linux looks for `libmpv.so.2` then `libmpv.so` by the loader's search; macOS for `libmpv.2.dylib` and `libmpv.dylib` by it, then in Homebrew's `/opt/homebrew/lib` and `/usr/local/lib` (an app from the Dock isn't given them); Windows for `libmpv-2.dll` and `mpv-2.dll` by the DLL search, then in each folder on `PATH` that has one, by its full path (the DLLs it needs come from beside it), `PATH` being the app's own and the one saved in the registry now, so a folder added since the app started counts. Nothing is downloaded. A failed lookup is remembered, and asked again only while someone's trying to watch a video (`mpv::Lookup`): a video about to show, a few seconds or more after the last ask; the window coming to the front while the install advice is on screen; the advice's Check again. An app with no video on screen never looks. mpv's software renderer draws each frame into memory at the size the pane shows it (the box in device pixels, so mpv scales), and the pane paints it as an image; no GPU context is shared with GPUI's renderer. The bytes reach mpv from memory (`mpv_stream_cb_add_ro`), never a path; mpv's config, scripts, `ytdl`, playlists and references are off, and FFmpeg may open no other URL (`protocol_whitelist`). **A video is decoded in a process of its own** (`media/mpv/serve.rs`), this same binary with `--video-worker`, as Chromium decodes in its sandboxed renderer: libmpv is loaded, the video demuxed and decoded, its sound played and its frames scaled there alone, and the app never loads libmpv. One worker to each video shown rather than one for all: a video that crashes or hangs its worker takes no other with it, closing a video (its diff, its tab, the hex view) is killing its process, and a diff shows two at most. The worker gets the video's bytes over its pipe, then the pane's asks (play, pause, seek, volume, mute, speed, the size it's drawn at), and sends back mpv's properties, the video loaded or not, and that an ask is done (`media/mpv/wire.rs`); the app checks what it reads, and a message that isn't one ends the worker. Frames come back through memory both processes map (`media/mpv/frames.rs`): two slots of up to 3840×2160 (a larger box is drawn from a frame that size, scaled up), mpv renders straight into a free one and the app copies it into the pane's image, as it copied mpv's target before, so a frame crosses once; through the pipe it would be copied twice more, 5.8 MB a frame at 1600×900. The app makes the memory: a `memfd` on Linux, sealed so the worker can't shrink it under the app's reads; POSIX shared memory on macOS; a section on Windows, its handle duplicated into the worker. The worker is held as the PDF one is (3 GB of address space, no core dump; a job object on Windows), with glibc's malloc kept to four arenas (`MALLOC_ARENA_MAX`: one a thread, 64 MB of address space each, took it to its limit on 16 cores with nothing in them). On Linux, more, as far as the kernel has it: it's killed when the app goes, gains no privileges, and Landlock lets it write no file but under `/dev` (sound and GPU devices), open no TCP connection or port, and signal nothing outside itself (`worker/confine.rs`). It still reads what the user can, and reaches local sockets, the sound server's among them: a seccomp filter fine enough for mpv, FFmpeg and every sound and GPU stack isn't one to keep working blind. macOS has the timeouts alone (it takes the address-space limit but doesn't enforce it). There a worker also calls itself background only before it loads libmpv (`stay_out_of_the_dock`): mpv makes a Touch Bar as it starts, which had AppKit register each worker as a second GitVolt, bouncing in the Dock. It says so in its own copy of Info.plist, which CFBundle lets it change though it isn't documented to. AppKit's `setActivationPolicy` was tried instead: it registers the worker first, and those 32–41 ms in the Dock pushed the other icons aside at every video opened. A worker that dies, says the video can't play, or stops answering is killed, and the pane offers the system's player, as for a video libmpv can't play; the other side's video plays on. Stopped answering: 20 s to load the video, 10 s to take a command or draw at a new size, and while it plays 10 s between two messages (its time moves many times a second); the UI thread never waits on it. Three threads a video in the app (one reads the worker, one writes to it, one watches it) and, in the worker, one reading the pipe besides mpv's two (one for commands and events, one that only renders), all asleep until the worker or the pane wakes them. In the verify container, a 1080p60 VP9 video drawn at 1254×705 device px (6 CPUs, Mesa's software Vulkan held to one thread so GPUI's drawing doesn't take every core): playing took 175–179% of a core against 170% in one process (the app 101%, the worker 74–77%), paused 0.0% in both, the worker asleep (no context switch in 10 s); proportional memory 365 MB paused against 333 MB, 453–479 MB playing against 422–427 MB: the worker's own mpv, FFmpeg and GPU drivers, and its copy of the video. Its sound output opens only at the first Play (`aid=no` until then). Play at the end starts it again: the worker goes by mpv's own end-of-file flag, where the in-process player read the pane's, which Play had just cleared, and stayed at the end. Each side shows its first frame, and the controls are Chromium's `<video controls>` measured on 1.8.1 at 120 %: the shade (sampled at ten heights, within 0.01 of Chromium's alpha), 48 px buttons 23 px above the foot, the bar 16 px in from each side and 4 device rows thick, Play and ⋮ within a pixel; they show while the pointer is on the video, and once it has played, while it's paused, as the web's `VideoPlayer`. A press on the picture plays or pauses; the palette's Play or pause the video does too. Nothing of mpv's is bundled: an LGPL-only libmpv with its FFmpeg and dav1d would add 7-15 MB to each platform's download and 25-40 MB installed, and an FFmpeg build of our own to keep patched for its security releases; mpv installed from the system's packages (or Homebrew, or mpv's Windows builds) is kept current by whoever updates it. Without one, or when mpv can't play the file, the pane is as before: the note, and Play in the system player opens that side (a read-only copy of a stored version) in the default app. Without one, it also says how to get it, as the status bar does for git-lfs (`media/install.rs`): on Linux by the distribution's family from `/etc/os-release`'s `ID` and `ID_LIKE` (Debian and Ubuntu `sudo apt install libmpv2`, Fedora `sudo dnf install mpv-libs`, Arch `sudo pacman -S mpv`, with Copy; a RHEL-like, whose own repositories have no mpv, or any other, its distribution's packages), on macOS `brew install mpv`, on Windows `libmpv-2.dll` from mpv's own libmpv download (`libmpv-<version>-x86_64-w64-mingw32-lgpl.zip`, Get libmpv) in a folder on `PATH`: neither Scoop's `mpv` nor `mpv-git`, nor winget's `shinchiro.mpv` or `mpv-player.mpv-CI.MSVC`, has the DLL (their archives hold `mpv.exe` alone), and shinchiro's builds keep it in a separate `mpv-dev` archive. Check again looks at once; installed, the videos start where they are, with no restart.
- **Ported, a forge-hosted video in a body (`md/view/videos.rs`, `MdVideo.tsx`, `videos.ts`):** an image link to a video (`.mp4`, `.m4v`, `.mov`, `.webm`, `.ogv`) in an MR/PR's description or a comment is fetched by the core with the account's token (`forgeVideo`), a host not the forge's own after Load video from <host> (`userAllowed`), at once as the body shows, one request a video for the session (the last six kept, as `loadForgeVideo`). While it loads, the web's box (240 px wide and a row high, as `.md-img-box`'s `min-height` wins over `.md-video-box`'s; ▶ and the file name); with libmpv it plays in place through the diff's player and controls, in a worker of its own, paused on its first frame, never autoplayed, at its own size or its `width`, no wider than the column and no taller than 480 px (`.md-video-el`); the player is laid over the box the layout keeps for it. Without libmpv, or when mpv can't play it, a box as large as its rows says so ("Video (VP9) plays in your system's player", or the web's "This video's format (HEVC) can't play here"), with Open in browser and Open with default app (`forgeOpenVideo`), and without libmpv the advice above. A failed fetch is the web's broken box ("Couldn't load: its link expired", or the forge's reason), a video not from the forge "Not loaded: GitVolt plays videos from the forge only". Space or Enter on it plays or pauses, or opens one that can't play here in the system's player. Beside the web's e2e step on the same fake GitLab uploads (`gpui-verify-6/forge-video/linux`; Playwright's Chromium, as CEF 1.8.1 can't reach the fake forge): the boxes' sizes and text, the clip at its `width=320 height=240` with its controls. Not ported: View full size and a click on the paused picture opening it (the image viewer shows pictures only: here a click plays), Chromium's full-screen button among the controls, and a player for a video inside a table's cell (the table scrolls and clips on its own). Each pane keeps what the header holds (a WAV's or FLAC's length, rate and channels; an MP4's or QuickTime's length, picture size and codec), Open in and Show hex.
- **CSV and TSV (`src/delimited.rs`):** `Source | Table`, its own pick kept app-wide; File View's table and Diff View's table diff (rows lined up, a changed row's cells marked, the old header shown removed), the web's limits (8 MB, 500 columns, a diff's 50,000 rows and 750 ms) with the reason in Table's tooltip. Every row one line, only those in view drawn.
- **Pages (HTML):** this build doesn't draw them: a bar over an HTML file's source has Open old preview in browser and Open new preview in browser (File View's, Open in browser), each side opened in the system's default app (a stored version as a read-only copy, as Open in… does). A stored side's copy takes along the files the page uses by relative URL (`page_export.rs`: stylesheets, scripts, images with `srcset`, media, CSS's `url()` and `@import`, a stylesheet's own too), read from that side's revision and written at their paths beside it, by the web view's rules and limits (`htmlAssets.ts`: 32 files, 8 MB); never a URL with a scheme, a root path or one above the repository. A working-tree side opens in place, among its files. Embedding a renderer (a system webview through wry in a child window, Blitz, or CEF in a pane) was looked at and deferred: the source and the browser cover it for now.
- **Fonts (`src/media.rs`):** the sample and Basic Latin's grid are drawn from the file's own outlines (`ttf-parser`) as one picture, never added to the app's fonts, so a repository's font can't change the app's text, and they can't collide with its families. TTF, OTF and WOFF (each table unpacked within a bound).

## Packages and updates (2.0)

This build ships as GitVolt 2.0 in every package the CEF app had, under the same names, so 1.x updates into it and a
package manager upgrades it in place (`docs/releasing.md`, "Upgrading from 1.x"). A build compiled with `GITVOLT_PACKAGED=1` is
GitVolt itself (`main.rs`): GitVolt's config, data and cache folders, the keyring service `gitvolt`, the single instance
and the window class `gitvolt`, so the settings, profiles, accounts and tokens of 1.x are simply its own; one from
`target/` keeps its `gitvolt-gpui` folders and the preview its `gitvolt-gpui-preview` ones. `GITVOLT_BUILD_VERSION`
stamps the version, as `just package` does for the CEF app.

- **The updater (`updates.rs`, `release_source`):** the packaged build asks GitHub's releases, as the CEF app does, and
  reads its install kind where each package puts it (beside the binary; `Contents/Resources` in the bundle). The rest
  is the core's, shared with the CEF app: the asset by install kind, the `SHA256SUMS` check, `pkexec apt|dnf|pacman`,
  the `.dmg` swap, the Windows installer. `GITVOLT_TEST_FORGE=http://127.0.0.1:<port>` points it at a fake GitHub, in
  any build. A build from `target/` and the preview keep `NoReleases`. The automatic check runs as the app's
  (`Api::update_checks`, 10 s after the start, then daily, Settings › Updates), which this build hadn't started. On
  Windows the installer's start (`quitting`) saves the session and quits, where the app used to stay and the installer
  waited on it.
- **About:** Check for updates works there, the line follows the check live, and the version line has a local
  build's stamp as the web's `(build …)`; the notices are read from `licenses/` on Windows and macOS too.
- **What's left of 1.x after the upgrade:** its Chromium profile in the cache folder (`cef/`), which nothing reads now.
- **A font:** with none of GPUI's fallbacks for the UI font installed (DejaVu Sans, Noto Sans, Ubuntu, Cantarell and the
  like), GPUI panicked at the first text; the CEF app needed no font of its own. Its last fallback (Arial) now resolves to
  the bundled JetBrains Mono when none of the others is there (`glyphs.rs`, `last_resort`), and the app says so once on
  stderr. The UI's own text doesn't get that far: a UI font that isn't there (GPUI's `.SystemUIFont` on Linux, which
  names IBM Plex Sans and logged "failed to load font" for every lookup, or a desktop font that isn't installed) is the
  bundled Ubuntu Sans, as the web's `--font-ui` has it after the system's fonts. A desktop always has one, and the packages still say
  so: the `.deb` depends on one of them, Arch's on `ttf-font`, the RPM recommends DejaVu.
- **The window's title:** `GitVolt`, as the CEF app's on every platform (`tauri.conf.json`'s; its page's
  `document.title`, "GitVolt — repository", only shows in its own title bar, as here under Separate). Linux had none, so a
  task bar that shows titles showed nothing. Checked against 1.8.1 on Xvfb: `_NET_WM_NAME` "GitVolt" in both, the
  repository open.
- **Checked (Linux, in containers):** 1.8.1's `.deb`, RPM and Arch package from its release, then this build's over
  them (`just test-upgrade`, Ubuntu 26.04, Fedora 45, Arch): each package manager upgrades `gitvolt` in place, none of
  1.8.1's 24-26 other paths is left, the 1.8.1 settings and profile are untouched and read (the light theme and a pinned
  recent repository show), the window opens with WM_CLASS `gitvolt` in GitVolt's own folders. `just check-arch-pkg`
  and `check-rpm-pkg` pass, the `.deb` is 36 MB against CEF's 170 MB. The update itself (`just test-update`):
  a fictional 9.9.9 on a fake GitHub, found by the automatic check, the pill, the dialog, Install and restart, apt
  installing the verified download through `pkexec`, and a new process started.
- **Checked (Windows, the maintainer's machine):** `package-windows.ps1` builds both installers (31.6 MB and 24.0 MB
  against CEF's 193 and 172); the NSIS one installed over 1.8.1 per user leaves `GitVolt.exe`, `licenses\`,
  `install-kind` (nsis) and `uninstall.exe` only, keeps the uninstall entry's place, the Start menu shortcut and Open in
  GitVolt, and the app starts in GitVolt's own folders; GPUI's own manifest (per-monitor DPI awareness) is kept. 1.8.1's
  installer over it put 1.8.1 back exactly.
  The MSI too, once the machine's old 0.2.0 MSI (from before the rename, the same UpgradeCode) was uninstalled: 1.8.1's
  MSI from its release (per machine, 243 files), then this build's MSI over it (`msiexec /i`, same version 1.8.1.0, so
  `AllowSameVersionUpgrades`): one GitVolt product under the UpgradeCode afterwards, `Program Files\GitVolt` down to
  `GitVolt.exe`, `install-kind` (msi) and `licenses\` (no `libcef.dll`), the all-users Start menu shortcut and the
  machine's Open in GitVolt on the new `GitVolt.exe`; started from an interactive scheduled task it ran from there and
  wrote only GitVolt's folders (`%APPDATA%\gitvolt`, `%LOCALAPPDATA%\gitvolt\logs`, not `gitvolt-gpui`). Its uninstall
  took the shortcut, the machine's Open in GitVolt and the folder, and left the per-user NSIS 1.8.1 beside it (its
  shortcut, its Open in GitVolt) starting as before.

## The CEF app's removal

After 2.0's packages landed, the CEF app went: `crates/gitvolt-app`, `vendor/tauri-runtime-cef`, the Tauri and CEF
dependencies (224 crates out of `Cargo.lock`), its build and packaging (the Tauri CLI, the CEF archive, `chrome-sandbox`,
the `.bdic` dictionary, `scripts/fix-deb.sh`), the release workflow's CEF jobs and its `app` switch, and the CI that drove
the CEF app (`mac-port.yml`, `windows-titlebar.yml`). What both apps used moved to `packaging/`: `app.json` (the version,
id and descriptions `tauri.conf.json` held), the icons, the desktop entry and metainfo, macOS's and Windows' files. The
scripts and recipes lost their `gpui` names and flags (`just package`, `scripts/package-deb.sh`, `scripts/licenses.sh`
into `target/licenses`, `target/release/bundle/`). `gpui-platforms.yml` is now `platforms.yml`, and on macOS runs the core's,
the forge's and the harness's tests too, as `mac-port.yml` did. The web UI stays, as the demo and the e2e suite's target,
without its Tauri paths; its Content Security Policy is `ui/csp.json`. This crate keeps its name: a build from `target/`
is still `gitvolt-gpui` (its folders, app id and keyring service apart from an installed GitVolt's), and the preview
(`GITVOLT_PREVIEW_ID`) still runs beside both. It now refuses a release build with the core's `testing` feature, as
`gitvolt-app` did. The comparisons with CEF below are history: 1.8.1 is the reference they were made against.

## Text fields' keys and pointer, against Chromium

A field (`ui/input*`) and the Markdown field (`md/field.rs`) were checked gesture by gesture against Chromium's `<input>` and
`<textarea>` on Linux, measured in Chromium 153 (headless, Playwright's build: the version CEF 1.8.1's editing code has
not changed in for these), and against the web UI's own key handlers on each field. Each row below is a test now
(`ui/input/tests.rs`, `app.rs`'s arrows). Word movement is Blink's (`position_units_word.cc`) on ICU's word breaks with
Chromium's patch to them (`wordbrk.patch`: a full stop joins digits only, a colon nothing), from ICU4X's segmenter's rules
(`icu_segmenter`, Unicode-3.0, `ui/input/words.rs`), 0.4 MB of a release binary. Its dictionaries for Chinese, Japanese
and the Southeast Asian scripts were 3.4 MB more, and are left out: a run of those scripts is one word, as in Monaco,
where Chromium stops inside it (`日本語の` 3, 4). Monaco's editors (the diff's working copy, the merge output) keep
their own words and undo, and the diff's own selection (its lane's).

| Gesture | Chromium (and the web UI) | GPUI before | Now |
|---|---|---|---|
| Ctrl+←/→, Ctrl+Shift+←/→ | To a word's end; a run of punctuation, symbols or emoji is a stop (`foo-bar` 3, 4, 7); `don't`, `v1.2.3`, `12.5` one word; `a.b`, `a:b` two; CJK by dictionary (`日本語の` 3, 4) | Letters, digits and `_` only: punctuation, symbols and emoji skipped, `don't` two words, CJK one stop | Chromium's, 23 measured strings; a CJK or Thai run one word, as Monaco's |
| Ctrl+→ at a line's end, Ctrl+← at its start | The next line's start (an empty line a stop of its own); Ctrl+← doesn't move in Chromium 153 from a line after text | Over the break to the next word | Chromium's →; ← goes over the break, as Ctrl+Backspace deletes there |
| Ctrl+Backspace, Ctrl+Delete | Chromium's words; at a line's start or end only the line break | The old words, and the line break with a word | Chromium's |
| Backspace over a cluster | An emoji sequence whole (flag, keycap, skin tone, ZWJ family); anything else one code point (`e` + ◌́ leaves `e`; Hangul jamo, Devanagari, Thai likewise) | The whole grapheme | Chromium's; Delete and the arrows still take the whole grapheme, as Chromium's |
| Undo grouping | Typing runs, Enter included; a Backspace or Delete after typing starts a step, typing goes on it; Backspace then Delete two steps; each Ctrl+Backspace a step; a paste or a caret move ends a run | Typing and deleting each a run; Enter, a step of its own | Chromium's |
| Up/Down in a textarea | Keep the column through a short line (and Shift+, and the page keys); the first line's Up to the start, the last's Down to the end | The column from the line before | Chromium's |
| PageUp/PageDown (+Shift) in a textarea | Caret and view a page, seven eighths of the view; the last page to the end | Not bound: on to the graph's | Chromium's; a field's go on |
| Up/Down, Ctrl+Up/Down in a field | The text's start or end (Shift selects); the app's list keys leave a text box alone (`isEditableTarget`) | On to the app: the graph's selection moved from an inline field (tab rename, branch and tag names, WIP row, create file, MR title) | The field's ends, and the app's arrows, page keys and Esc leave a field's keys (`in_field`) |
| Esc in a field that doesn't claim it | Nothing; a review comment's box arms Cancel, a pending comment's edit ends | The app's Esc: closed the diff or the MR flyout | The owner's `on_key_down`, as the web's |
| Home/End (+Shift), Ctrl+Home/End, Ctrl+A | The visual row in a textarea, the text's ends | Same | Same |
| Left/Right on a selection | Collapses to its start or end | Same | Same |
| Paste into a field | Line breaks at the end dropped, each other one a space (CRLF one) | Every run of breaks one space | Chromium's |
| Paste into a textarea, caret after a paste | CRLF and CR to LF; the caret after the text, nothing selected | Same | Same |
| Shift+Delete, Ctrl+Insert, Shift+Insert | Cut, Copy, Paste | Paste only | All three |
| Double click | ICU's word, a run of spaces, or one mark; on a break the word after it | Letters, digits and `_` | ICU's (a CJK run whole, `don't`, `12.5`, `a_b` of `a_b.c`) |
| Triple click | A field's text; a textarea's paragraph with its line break | The line without its break | Chromium's |
| A drag after a double or triple click | By words or paragraphs, the clicked one kept | By words or lines | By words or paragraphs |
| Shift+click | Extends; after a double or triple click by words or paragraphs | By characters always | Chromium's |
| A press on the selection, dragged | Moves the text within the field (Ctrl copies), the moved text selected, one undo step; the drop point's caret shows; released where it was, the caret there | A new selection | Chromium's within the field; `gpui-verify-6/keys-fields/pair-drag.png` |
| Middle click | Pastes the primary selection where clicked | Same | Same |
| Right click | Selects the word, the field's menu | Same (`spell` lane) | ICU's word |
| Tab, Shift+Tab | The next or previous control; a dialog keeps it in itself | Only in dialogs and the open screen, then from a field: from a slider, an edge or a switch nothing | The window's next tab stop from whatever has the keyboard (a field, a Markdown field, the controls that are stops), unless it takes Tab itself (a flyout's ring, a popover, a page's links, the editor) |
| IME | Preedit underlined, committed, cancelled by the input method; Enter and the arrows are its own while composing | Same | Same; a popup's Enter waits for the composition too. Not run under a real input method (none in the container) |
| Placeholder, empty field's caret, a long line | Caret at the start over the placeholder; the view follows the caret | Same | Same |
| `:` and `@` completions (`useCompletion.tsx`) | Enter, Shift+Enter, Tab and Shift+Tab pick; Shift+↑/↓ move; closed while the field hasn't the keyboard; a paste doesn't open one | Shift+Enter a new line, Shift+↑/↓ selected, Shift+Tab moved on; `@`'s stayed open after a blur and opened on a paste | The web's |
| Commit summary and description (the WIP box, a reword, the HEAD message) | Enter or Down: the description at its start; Up: the summary's start, from the description's first line (Shift too) its end | The HEAD message editor's Down moved the graph, its Enter left the caret where it was; Shift+Up selected | The web's |
| Palette, find box | Palette: Shift+↑/↓ select, Ctrl+Enter nothing. Find: Shift+↑ the previous match, Shift+↓ selects | Shift+↑/↓ moved the palette's row; find dropped both; Ctrl+Enter ran an entry | The web's |
| Dialog filters (shortcuts, the activity's commands) | Esc closes the dialog, text or not | First Esc cleared | The web's |
| Tab group name, MR title, Settings' search | Enter closes the menu, back to the chip; a blur saves the MR draft; Esc with a query clears it and focuses the search | The menu stayed; no save on blur; the focus stayed | The web's |

On macOS a field takes Chromium's Mac keys, which are Cocoa's text view's (`bind_keys_on`; `ui/input/tests.rs` binds each
platform's set and runs it): it had Linux's before, so Cmd+C, V, X, A and Z did nothing in any field.

| Gesture | Linux and Windows | macOS |
|---|---|---|
| Cut, Copy, Paste, Select all, Undo, Redo | Ctrl+X, C, V, A, Z, Shift+Z and Y; Shift+Delete, Ctrl+Insert, Shift+Insert | Cmd+X, C, V, A, Z, Shift+Z |
| A word left or right (+Shift), delete one | Ctrl+←/→, Ctrl+Backspace/Delete | Option+←/→, Option+Backspace/Delete |
| The visual line's start or end (+Shift) | Home, End | Home, End, Cmd+←/→ |
| The text's start or end (+Shift) | Ctrl+Home/End; in a field Ctrl+↑/↓ too | Cmd+↑/↓ |
| Delete to the line's start or end | nothing | Cmd+Backspace, Cmd+Delete |
| Emacs-style | nothing | Ctrl+A/E the logical line's start and end, Ctrl+B/F/P/N the arrows, Ctrl+H Backspace, Ctrl+D Delete, Ctrl+K to the line's end (at its end, the break) |
| A dragged selection dropped | Ctrl copies | Option copies |

Ctrl+Enter and Cmd+Enter submit on every platform, as the web takes either. The editors' find box toggles with Monaco's
chords, Alt+C/W/R/L, Option+Cmd on macOS (Option alone types a character there), and its tooltips say which.

Read-only text the web let Chromium's page selection take was checked the same way (Chromium 153 on paragraphs, `br`, list
items, a table's cells and a `pre`): rendered Markdown (`md/view`: MR and PR descriptions, comments, the rendered diff, File
View's Rendered, What's new), CSV and TSV cells (`delimited/select.rs`), and the details panel's commit message.

| Gesture | Chromium | GPUI before | Now |
|---|---|---|---|
| Double click | ICU's word (above) | Rendered Markdown: letters, digits and `_`; a cell: UAX #29's words; the commit message: nothing selectable | ICU's, in all three |
| Triple click | The block, a `pre`'s line, a `br`'s line, with its line break; a table cell's text alone | Markdown: the line without its break; a cell's text | Markdown: with its break; a cell's text |
| A drag after a double or triple click | By words or paragraphs, the clicked one kept, either way | Markdown: by characters from the press, the clicked unit lost going back; a cell: no drag at all | Chromium's; a cell's drag goes by words or whole cells |
| Shift+click | Extends, by the last press's unit | By characters | Chromium's |
| Ctrl+C | The selection | Markdown and cells: the selection | Same; the commit message's too |
| The commit message | Selectable: the summary and the body, one selection across both | Not selectable | Each selectable (`TextInput::plain`: no caret, not a Tab stop, as tall as its wrapped lines, the app's keys go past it but Copy; its menu Copy and Select all); `gpui-verify-6/keys-fields/pair-message.png` |

Left: a selection doesn't cross from the commit's summary into its body, or from one rendered Markdown view into another;
in rendered Markdown a triple click on a table's cell takes its row (the text stream separates cells by tabs, as code keeps
its own); a copy of a triple-clicked paragraph drops its trailing breaks, where Chromium's keeps `\n\n`. The activity log's
command details, an update's output and command and the Open screen's error, selectable in the web, are plain text here, and
a PDF has no text layer ("Differences from the web UI").

Left, on purpose or for later: Chromium 153's Ctrl+← doesn't move at a line's start after a line with text (above), and its
textarea starts a new undo step at a new line's second character (`ab`, Enter, `cdef` undoes `def` first): neither is
copied. A dragged selection moves within its field only: not to another field, another program or from one, and with no
drag image. In the verify container CEF stops painting the dragged selection while its X11 drag runs (no window manager
there); GPUI keeps it. A drop on the field's padding, outside its text's box, cancels. Ctrl+Shift+Backspace, a Backspace
in Chromium, isn't bound. Ctrl+↑/↓ in a field whose owner claims the arrows is an arrow to it. Tab goes through the window's tab stops, fewer
than the web's focusable elements: a row's buttons and most toolbar buttons aren't stops. The graph, the file list, a
diff's text and the tab strip take the keyboard without being stops (the window's own focus holds it), so Tab from them
goes to the window's first stop and Shift+Tab to its last, where the web's goes on from that zone (the sidebar, the
graph, then the details).

## Not there yet

By size of the work: checks on macOS and Windows. Neither has been used by hand. Windows 11 has run the release build by script (its views, the fake forge's account, list and a merge request, and videos: below) and its title bar by injected input ("Real input"); macOS only CI's build, tests and screenshots. In the diff: moved-code detection, code lens, and the legacy algorithm the web takes for a large diff with many changes ("Differences from the web UI", the diff's lines). The editors' keys by the drawn line in wrapped text, and Monaco's multiple cursors and column selection ("The editors' keys, against Monaco"). Text fields: a selection dragged to another field or program, and the rest of "Text fields' keys and pointer"'s last paragraph.
Videos ran on Windows 11 (`gpui-verify-6/forge-video/windows`): the release build, by script, on a fictional repository's VP9 WebM and H.264 MP4 (640×360 with sound) changed in a commit. Without libmpv each side said so, with Play in the system player and the advice; libmpv was then installed as the advice says (mpv 0.42.0's `libmpv-2.dll`, LGPL build, in a new folder added to the user's `PATH`) while the app ran, and Check again found it with no restart, from the registry's `PATH` (the app's own hadn't the folder). Each side's worker loaded `libmpv-2.dll`, drew its first frame through the section duplicated into it, played, and paused with the controls showing; the sound output opened at the first Play (`AudioSes.dll` loaded in that worker); another file's diff ended both workers and started two; the app exited 0 with no process left. Not checked there: what the sound sounded like, a worker's crash or hang, the job object's limits, the advice's look in the light themes.
Videos ran on macOS 27: a debug build in an app bundle, by script, on two H.264 MP4s changed in a commit, with Homebrew's mpv 0.41.0. Each side's worker drew its first frame through POSIX shared memory and was registered with LaunchServices as background only, the app alone as one for the Dock; another file's diff ended both workers and started two; the app exited 0 with no process left. A worker driven over its pipe played an MP4 with sound, muted. Not checked there: what the sound sounded like, the controls by hand.

The forge's flows ran by script against the harness's fake forge only (GitLab, GitHub, Forgejo), never a real one; by real input against the same fake forge, GitLab only.

GPUI from zed-industries/gpui ("Dependency"), from the GitVoltApp/gpui fork's `gitvolt/main`. Not run on the new GPUI: the app by hand on any platform, macOS at all (no build), the activation token on a Wayland compositor,
an idle X11 window's wakeups. What it makes removable, not removed: `src/svg.rs` (GPUI no longer reads an SVG's
outside files, gpui#571) and `src/bordered.rs` (GPUI samples an image only inside its atlas tile, gpui#370; the pixel
probe now checks that unbordered pictures keep their edge too). A GPUI test task woken from a tokio thread fails the test
unless the test allows parking (v1.27's scheduler had the same check): `settings::network`'s password test failed so
in two of four Windows runs and now allows it; other tests that await the runtime could do the same.

**Not planned:** comments on a rendered Markdown diff's blocks.

On Windows, Alt+Space's window menu (the web's `window.menu`, under GitVolt's own title bar): `chrome::win::system_menu` shows it for a right click, at the pointer; the key would show it at the window's corner. `just parity-strings` lists it as left.

The packages (2.0) on macOS: the keychain asks. A dry run of the release workflow (no tag) built all three
jobs and ran `macos-upgrade` (`scripts/test-macos-upgrade.sh`): 1.8.1 from its release moved a fictional
token into the login keychain, then 2.0's bundle over it started under the hardened runtime with 1.8.1's settings and
tab, but the keychain asked for the login password ("GitVolt wants to access key "gitvolt"") before giving it 1.8.1's
item. Both bundles have the same designated requirement (`com.gitvolt.desktop` and the certificate's root), and the
item's trusted application is that requirement, but it also has a partition list, `cdhash:` 1.8.1's own binary: an app
signed without a Team ID (the release's self-signed certificate) gets one, so any other binary is asked: a next 1.x as
well, by the same rule (not tried). Only a Developer ID (a Team ID's `teamid:` partition) would carry tokens over
silently; until then a user answers with the password, Always Allow, after each update. The rest passed there: no CEF
left in the bundle, the running process under the hardened runtime, GitVolt's own folders, and the `.dmg` update itself
(a fictional 9.9.9 from `scripts/fake-releases.py`, driven by a script: a scripted run updates from a fake GitHub on this
machine only, `updates::scripted_updates`): the pill, the dialog, the download checked against SHA256SUMS, the bundle in
`/Applications` swapped and a new process started from it. That run's screenshots keep the unanswered keychain dialog
from the start before (nothing here can answer it). openSUSE wasn't tried (its font and Vulkan driver are only
recommended, by Fedora's names). 1.x's CEF profile (`cef/` in the cache folder) stays after the upgrade. 2.0 only reads it: its custom dictionary's words, and once (`src/local_storage.rs`) its Local Storage, a LevelDB read into memory and opened there with `rusty-leveldb`: the unsent commit and MR/PR drafts, a merge's message set aside, and the view preferences 2.0 keeps too go into `drafts.json` and `layout.json`, never over what's there. Not tried against a real 1.8.1 profile (the test writes Chromium's key format with LevelDB itself); its origin isn't checked, any origin's `gitvolt.*` keys count.

## Real input

Everything above first ran from the tests and from `GITVOLT_SCRIPT`, which sends events through the window. Since then the app has run unscripted in a nested KWin, with a device's events through the compositor (`crates/gitvolt-gpui/tools/flows/`, README), and that found bugs no script could: the app panicking on every start, the wheel at 81 px a notch in the graph and 117 in a diff, a mouse drag selecting nothing in any editable file, a tab not following its worktree, Enter in the profile dialog panicking. What this covers is what the flows check, in the fixture's git state, the fake forge's log or the app's own state, and pictures that were read.

- **Run on Xwayland and native Wayland (`NATIVE=1`), by the suite:** first start, start with a path, tabs restored, a later launch handing its path to the first and exiting 0, quit by the window's button with no socket left, closing with unsaved edits (Save, Esc, Discard), window size kept, maximize and restore, minimize and a later launch bringing it back; a drag's, a double and triple click's and Shift+click's selection in a diff, Ctrl+C into the commit box, a drag past the text's edge; every shortcut of the command table by chord, the arrows, Home, End and the page keys in the graph, Shift+Down; the German layout's AltGr characters and umlauts in a field and `Ctrl+,` `Ctrl+-` `Ctrl++` `Ctrl+=` `Ctrl+/` `Ctrl+0` `Ctrl+Shift+1..3` by physical keys; a spinner's cost and hung fetch's Cancel; a stale save's Overwrite and Reload, a hidden tab's unsaved close, undo and redo in an editor, Discard hunk, Stage hunk; the panel, tab, chip and rebase row drags and Esc in them, the split button's press-hold and press-drag-release, the merge tool's ticks, panes' selections and scroll sync by the ruler and minimap, Rendered Markdown's drag selection (`drags`); fast-forward, a chip drag's menu row, soft and mixed reset, Set upstream, a tag's push and delete on a remote, Copy URL, Remove remote confirmed, the compare's swap; cherry-pick and revert stops through the merge tool; Create worktree, a worktree row's double click, checked-out-elsewhere's links, Remove worktree With branch; saved tab groups, profile delete; system title bar, the git-too-old screen, a folder dialog with no portal; Alt+click; details toggle and a live theme switch with a diagram open; submodule Update, Initialise, Sync URLs, Remove; a file and a repository deleted while open, quick clicks, the smallest window. Random input: about 2,200 actions on each backend and 2,500 more on Xwayland, 1,000 on each after the parity round, and about 1,350 on each on 55263b6's final code, no panic and no hang.
- **Run on Xwayland only:** the wheel, by the suite in the graph, a diff, the sidebar, a file list and a menu, by hand in Markdown and the merge tool's scroll sync; 4000 commits under the wheel; the right edge's and a corner's resize, a window drag from the title bar and a double click on it; the rebase editor's Undo and Redo of the plan, bare keys, Ctrl+Up and message by double click; the palette's Interactive rebase with an upstream; Rendered Markdown's F7 and ruler; submenus by hover and arming's cancel, by hand. Against the fake forge: an account by the settings page, the MR view's wheel, a note, reply and resolve, a note's edit and delete, a reviewer added, the reaction picker's search, Approve's arming, Create MR's flyout opening.
- **Added by the 1.5.0 round, on both backends unless it says (`titlebar`):** Separate, Combined and System across real restarts by the button, the new process checked to be this binary in the isolated folders; Restart with unsaved edits, Esc and Discard edits; the groups' keys and Tab; what moves the window (a position only on Xwayland); the bell's two clicks; 30 tabs in Combined; maximized; an X11 session's fixed System, Xwayland only. On Xwayland only (`accounts`, `leftovers`): two accounts on the fake forge, a repository picking the second, a restart keeping it, Remove's caption, no token in the log, profile or dump; the banner's Use, Queue Clear and Resume, Alt+click on a folder, the update dialog's Restart with unsaved edits (under `GITVOLT_FAKE_UPDATE`, so the core then says there's no update to restart into), auto-merge set and cancelled, Discard draft, forks' second page.
- **Added after the first use by hand (`ruler`, on both backends; `reviewrange`, `mergebtn`, Xwayland):** the overview ruler, File View's minimap and the graph's scrollbar held without the view moving, pressed off the ruler centring there, a drag going on off the strip until it's let go; the open file's row closing it and opening it again; a maximized window's edges doing nothing; a drag from the "+" over three lines, blue while it goes and yellow with the box open; GitHub's Merge split button's height, divider and hover, beside the CEF's in a picture. Then, from use on a real Forgejo (`mergebtn`, `reviewrange`): Merge armed with its label grown left inside the view, its right edge kept and the chevron beside it, Esc disarming; a PR's card with a long title over the open view; Submit review opened by Mod+Alt+R and from the chip's menu, typed into, clicked into and typed again, its text drawn.
- **Added by the parity round (`strip`, `rows2`, `clone`):** a tab's drag, into, out of and onto a group, a group by its chip, Esc in a drag, the chip's list, Rename in place; settings' Tab stops and the trap, a page's scrollbar track, a lane and a rule dragged, a theme switch with a source diff open, find's toggles, the Colour row's strip, sticky scroll; a clone's Cancel under a hung `git`; the Create flyout's target and draft.
- **Run on Windows 11 (build 26300, 100 %) by injected input, beside CEF 1.8.1 (`gpui-verify-6/win-caption`):** under Separate and Combined, each window button at rest, hovered and pressed, close's red, the maximised bar and its restore glyph; `WM_NCHITTEST` answering `HTMINBUTTON`, `HTMAXBUTTON` and `HTCLOSE` over the buttons, `HTCAPTION` over the title, `HTTOP` on the top edge; maximise and restore by the button, by a double click on the title and on Combined's strip; a drag by the title (the system's) and by the strip (`SC_MOVE`); the right click's menu and Maximise picked from it; `SC_KEYMENU`, what Alt+Space sends, showing the menu; a resize by the top and right edges; minimise; close. Win+Z puts Snap Layouts under the maximise button. Found and fixed on the way: GPUI's `zoom_window` only maximises on Windows, so neither the button nor Combined's strip restored (`win::restore`); nothing moved the window from the strip (no `start_window_move` there); a double click on the title was GitVolt's and the system's both. Not run: the flyout on a real hover (injected input doesn't raise it, not even over a WinForms window's maximise), Alt+Space itself (PowerToys Run holds it on that machine), full screen (nothing in the app goes there).
- **A zoom changed while running (`gpui-verify-6/zoom`), headless:** Xvfb at a desktop's 100 % and 125 % (xdotool), native Wayland in GNOME's mutter at 100 % and 125 % (its remote-desktop input), CEF 1.8.1 beside it at 100 %. The status bar's zoom by clicks to 120, 80, 150, 100 and 120 %, a saved zoom at the start, Ctrl+= Ctrl+- Ctrl+0; at each, the window's scale and size, a click on a graph row, Fetch's tooltip at the pointer, a collapsed row's panel opening on a rest and closing when the pointer leaves it, inside the window and out of it, a row's menu and its Copy SHA, the Settings button, the branch picker under its anchor. Found and fixed on the way: a zoom chosen while running never reached GPUI's window (its resize ran inside the app's update, where GPUI refuses another), so the app went on drawing at the old zoom while the pointer was read at the new one, a click landing rows away and the right and bottom of the window out of reach; and a pointer leaving the window from a collapsed row left its panel open, at any zoom, since GPUI keeps the pointer's last place inside and hovered the row again (`zoom::moved_out` moves it out first).
- **Not run by real input:** a wheel on native Wayland (the fake device has no notch and GPUI drops it; `zoom.rs`'s conversion has a unit test); IME (no input method in the nested compositor); resize edges on Wayland; a clone's credentials; LFS Download (no LFS storage in a fixture); git flow's conflict toast; Rebase stack with merges, a stack push failure; a successful Choose on the Open screen's banner (the nested compositor has no portal to answer); swipe handle, PDF ruler and font bars; `<video>` in Markdown; forge: file, tag, Monaco and remote forge rows, Use as the main remote, the push toast's link, the remote picker, stacks on GitHub and Forgejo, settings and Hosts rows, GitHub's and Forgejo's views; a selection's primary selection across another program; the CEF reference wasn't run under the same input, so "as the web's" here means its code, unless the section below says it was compared.

## What a frame paints, tested

Paint bugs a layout test can't see (a menu under a floating panel, a dot 2 device px here and 3 there, a 1 px border
that rounds to nothing at 120 %) are checked on the frame's scene, in device pixels as the renderer gets them:
`src/visual.rs` (tests only) reads `Window::painted_quads()`, each quad's draw order and bounds after clipping. The test
window draws at 2x; `visual::at_scales` draws a view again at 1, 1.2, 1.25 and 1.5x and, at each, at offsets that put a
mark on each fraction of a device pixel. Checked so far, each test failing with its fix reverted: a row's menu drawn over
the reveal panel (a42cf05c, `a_rows_menu_is_drawn_over_the_panel`), the graph's dotted lines' dots one size (c64283ad),
Show whitespace's dots one size (69192d74), a Markdown table's borders one device pixel thick and all there (e8d04f2a).
Icons too, through the fork's test hooks (below): `visual::with_icons` runs a test in an app with the app's icons as its
assets, and the frame's sprites are read with its quads; a stash node's square holds the archive icon in its lane
colour (1ea48a0b, `a_stash_nodes_square_holds_the_archive_icon_in_its_lane_colour`, failing without the icon). Glyphs
aren't drawn there (the test platform's text system), and what pixels show is the pixel tier's.

The pixel tier, `just visual` (CONTRIBUTING.md), is opt-in, for a change to how something's drawn and before a release.
`src/visual/pixels.rs` runs a test app with the fork's `build_with_assets`: the bundled JetBrains Mono for all text (no
system font read: there's no OFL UI font in the repository, so the goldens' UI is monospaced), the app's icons, and
`gpui_wgpu`'s headless renderer, the one the Linux app draws with, on Mesa 26.0.3's lavapipe pinned in
`tools/visual/Containerfile` with one rasterizer thread. Each key screen is drawn at 125 % in the 1600×900 test window
and a region of it compared with `crates/gitvolt-gpui/tests/goldens/<name>.png`, ±2 per channel on all but 8 pixels; a
mismatch writes `target/visual-report/<name>.html` (golden, drawn, difference). The screens: the graph with chips, tags
and a stash (`graph`), a split diff with Show whitespace and the caret word's occurrences (`split-diff`), an MR view with
its Stack section and a Markdown table (`mr-stack`), a row's menu over the reveal panel (`reveal-menu`). One pixel probe,
exact and golden-free: a bordered picture drawn larger at 125 % keeps its colour to its edge beside another in the atlas
(d174b4f2, 05b7de9f), with unbordered ones in the same scene showing the bleed it would catch. With the stash icon taken
out, `graph` failed on 200 pixels. A run after the first build takes about 6 s of tests (8 minutes to build cold at 3
jobs). Not on Windows or macOS: Windows has no headless renderer in GPUI, and macOS' Metal one isn't lavapipe's pixels.

## Compared by eye with CEF

**1.5.0, the release package unpacked, its update check and avatars off, nothing connected from it,** in a nested compositor at 1600×900, the same clicks on both: Separate and Combined, one tab and 18, a tab hovered with its tooltip, Settings › Appearance with the offered restart, both groups and the keyboard's ring, the Open screen with a URL typed, a hidden folder's row and its graph. Its font here isn't this build's (Chromium's `system-ui` with no desktop session), so text widths differ by a few pixels; everything else lands on the same pixels but the 1-2 px below. Maximized and System were only looked at in this build's pictures. By reading only: the popover Restart opens (the flow's picture is under the button, as `askChoice` places it), a real Combined drag on CEF, and all of main's accounts UI: no package exists for 55263b6, so Accounts and Forge account were matched to `AccountsSection.tsx`, `repository.tsx` and their tests, not by eye.

The same window size (1600×900), the 1.4.1 build (261a31a) in a nested compositor, and a picture of each read:

- **The main view:** graph and details, a source diff inline and split, File View with the find widget, Rendered Markdown's diff; a diagram.
- **Themes:** Light, Monokai, Darcula, GitHub Dark and Solarized Light, over a source diff; the theme page in Light.
- **Settings:** every page (General, Appearance, Theme, Graph, Branch presets, Diffs and editors, Fetch and push, Keyboard, Advanced, Git identity, Editor and folders, Accounts, Hosts, Repository, File colours, with a scope in it).
- **Floating things:** the profile menu, the branch picker, the presets menu, Add remote, Create worktree, Add submodule, Set up git flow, the palette, the hamburger, the Open screen.
- **In Playwright's Chromium on the fake forge** (`forgeref.mjs`; the CEF build can't be pointed at one, and headless hides scrollbars): the MR/PR view on GitLab, GitHub and Forgejo.

**The graph's chip stack, at 120 % with Ubuntu Light 11, beside CEF 1.8.1 (`gpui-verify-6/chip-stack`):** a commit with
four labels shows its first chip and `+3`. Hovering the first chip, as hovering `+3`, floats the stack of every label
(`table/float.rs`, `chips.rs`'s `chip_float`): the first over the chip, the rest below it with no gaps, all as wide as the
widest and never narrower than chip and `+3`, opaque over the rows and the graph, the first row lit and a hovered one at
35 %. It stays while the pointer's on the chip, the badge or the stack, and the row under it stays hovered (its ground,
lit chips and badge, its dimmed membership chip); leaving them all closes it. It's placed once, as the web's is measured
on mount: a wheel moves it with its chip, the rows' edges clip it, and it goes once its chip has scrolled out of them.
A menu opened from one of its rows keeps it until the pointer moves. Each row is its label's chip:
its branch's focus, its press, double click, Alt+click and menu, its icons' and a tag's tooltip beside the stack at that
row's height. A single label floats its untruncated copy instead, as every other shown chip does. The `+N` lights with
its row as the web's. Pictures: the chip, the badge, moving down into the third row, a row's icon and a tag row with
their tooltips, the single label. A stack row's right-click was checked by a test, not in the container: there, a right
button opened no menu on any row (a plain row's either). The dimmed membership chip and the rebasing chip float their
copy too.

**The graph's chips, beside CEF 1.8.1 at 120 % (`gpui-verify-6/graph`, `pair-*.png`):** a stack with branches, a remote
branch and two annotated tags (filled), one only local with its remote's at another commit (the laptop and an orange
cloud) and its tooltip, the other's card; another worktree's detached HEAD and its path; a commit's dimmed chip,
truncated, and its copy; `main` dragged over a branch's chip (faded at home, the copy outlined) and over a stack's row,
outlined; the rebasing chip's copy and tooltip, and the icon-only HEAD beside it, its copy and `HEAD (detached at …)`.
A branch dragged over a float wasn't followed (the float hid the window's move listener); it is now.

**The merge parent picker, beside CEF 1.8.1 at 120 % (`gpui-verify-6/parent-picker`):** a merge's files have
`vs 1st parent | vs 2nd parent` over them, a button for each parent (an octopus's `vs 3rd parent` too), the web's
`ParentPicker` (`DetailsPanel.tsx`), `details/view.rs` here: shown for one commit with two parents or more, each button tipped with its parent's
whole hash. A pick closes the open file at once and reads the list against that parent (`FileList`'s `parent`); the
pressed button stays the list's until the new one's in. The pick holds while the commit stays selected (a reload keeps
it), the rebase editor puts it back with the selection, and any other selection starts at the 1st. What goes by a file's
old side follows it (`Tab::old_commit_of`): a page's relative files, a deleted file's commit in its menu, its history.
The buttons aren't Tab stops, as the panel's others aren't; their keyboard way is Diff against parent… in the palette.

**A rendered diff's ruler, beside CEF 1.8.1 (`gpui-verify-6/md-ruler`):** both apps mark the same blocks alike (a
changed paragraph orange on both sides, a block one side has red or green); CEF's ruler showed more red and green
because `RulerFrame` paints every changed mark first, then the removed, then the added over them, and at a strip's scale
marks lie over each other (some 950 changes among 4,000 blocks on 700 px). This build laid them in the document's
order; it lays them as the web does now (`Mark::ruler_layer`), the table diff's ruler too. In that pair CEF's old column
has no bar beside a changed paragraph: a large diff renders in chunks under `content-visibility: auto`, which clips
what hangs out of a chunk, and the old column's bar is 12 px out of it (below, "Better than the web UI").

Not side by side: the fork notice, the Stack panel and Create stack MRs (the reference's fixture wouldn't offer the row, and the release can't be pointed at a fake forge), the ⋮ hidden list (a hidden folder's row was, the list wasn't reached on the fixture), clone progress once it's running (the fixture's hung `git` didn't start in the release: Clone stayed disabled there with no destination, and this build's picture is the only one).

## Differences from the web UI

Known, in the area that's there:

- **The diff's lines:** what changed is worked out as Monaco 0.57's `DefaultLinesDiffComputer` (the web's `advanced`) does it, ported whole (`diff/lines.rs`): lines compared without the whitespace at their ends, by its weighted LCS under 1,700 lines and by its own Myers past it (one pass from the start, its `FastInt32Array`'s quirks included: they decide between equally short ways), its shifting and joining heuristics, then each change, and each equal line whose whitespace changed, compared character by character; the lines those characters are on are the change, and the characters are its marks, drawn as Monaco decorates them. On 210 file pairs from consecutive commits of public repositories and this one's (150 past 1,700 lines: lock files, generated CSS and JS, CSV, long source files, changelogs), the port gives Monaco's changes, lines and characters alike, for all 60 short pairs and 148 of the 150 long ones; the two left are where Monaco itself gave up at its 5 s timeout. Past 1,700 lines what ships lines up by anchors instead (`diff/anchors.rs`, the lines found once on each side whose neighbours are equal lines too, in the same order on both) with Monaco's Myers between them, so a keystroke compares again only around it (`diff/kept.rs`): 143 of the 150 long pairs are Monaco's, lines and characters; in the other five Monaco's one pass over the whole file takes another, equally short, way (a block reformatted around a line it kept, two lines swapped), which only a pass over the whole file, too slow for a keystroke, would find. Not here: the legacy algorithm the web takes above 80,000 changed characters (12 of the 210 pairs, 7 of them drawn otherwise by it), and Monaco's 5 s timeout (GPUI's line diff stops at 3 s and shows the file as one change). A change that's mostly one side's text (a long file cut down to a few lines) isn't compared character by character past about 0.1 s of Myers' steps, a bound worked out before it starts (`MYERS_MAX_STEPS`): its characters are all changed past those both sides start with, where Monaco takes seconds and, past its 5 s, the same without that start ("A long file cut down to a few lines", below). An empty text is no lines here, one empty line to Monaco. `the_changes_are_monacos` pins the diff to Monaco's output on generated fictional texts (`testdata/monaco-diffs.json.gz`, written by `assets/monaco-diffs.mjs`), and `ui/src/diff/monacoDiffs.test.ts` that file to Monaco itself.
- **Occurrences** (`diff/view/occurrences.rs`): the caret in a word marks its whole-word, case-sensitive occurrences 50 ms after it stops, and a selection on one line its text's others, by Find's Match case and Whole word, as the web's Monaco does (its word highlighter's textual provider and its selection highlighter, its word pattern and separators, its 999 matches and 20 MB / 300,000-line ceilings); the word's show in File View's minimap and scrollbar, in the strip beside Inline's and Hunk's ruler and at the right edge of Split's side, where each Monaco editor's own overview ruler is (`centre_lane`, `ruler_marks`). The minimap draws Monaco's decorations over its text (`renderDecorations`): a band across it at half strength on the selection's lines (`minimap.selectionHighlight`, else the app's selection), then on each other line with an occurrence, then the selection's and the occurrences' characters. Not here: F7 / Shift+F7 don't step through them, as they're the app's Next and Previous change.
- **Tooltips:** whole at once, with no 150 ms fade-in: the maintainer read the fade as a delay. One at a time, the innermost
  target's winning (an icon's over its chip's), as main's e7c11981; in a chip's hover stack they go beside the stack, at
  the hovered row's height (`Placement::RightOf`, the web's `inStack`).
- **Space:** a button (`controls::tabbable`) acts as Space comes up, as a browser's, and not if the keyboard went on
  meanwhile; a switch, a theme card or a settings radio still acts as it goes down, where a browser's checkbox waits
  for the key's release too.
- **Quit on macOS:** ⌘Q runs the app's Quit action, including its unsaved-changes check; settings and profile saves are
  awaited before it exits. The browser UI cannot quit its host application, so it has no equivalent.
- **The macOS menu bar** (`mac_menu_bar.rs`): the app menu, Edit, Window and Help. A page has no menu bar of its own, so
  the web UI has no equivalent.
- **The UI font** is `system-ui` as Chromium has it: GTK's `gtk-font-name` (GNOME's `font-name`, or `settings.ini`),
  fontconfig's `system-ui` only without one. Chromium draws it with the desktop's subpixel (LCD) antialiasing and slight
  hinting; GPUI's Linux renderer draws grayscale and unhinted, which reads heavier, and has no setting for either.
- **Text widths:** compared at 120 % app zoom on a 1x screen, a line of UI text is 1-2 % off Chromium's (wider at
  13 px, narrower at 12 px), so a description can wrap a word earlier or later: GPUI places glyphs at their fractional
  advances, and Chromium's placement at that zoom isn't that. Sizes, line heights and boxes are the web's.
- **A secret field** (a token) shows a `*` for each byte typed, where a password input shows a dot for each character:
  the field lays out, places its caret and selects by the text's bytes, one to one with the stars. Tokens are ASCII.
- **Settings are saved** as they change, one save at a time with only the latest waiting, where the web debounces them
  150 ms: either way the core keeps the last.
- **About:** the licenses are this build's own (`scripts/licenses.sh`), read where each platform's package puts them.
  A package build checks for updates as the web's About does; a build from `target/` and the preview have no releases, so
  Check for updates is off there, with a line saying why. The version line names which build it is (GPUI, the preview)
  unless it's the packaged app.
- **Title bar:** Linux's wording only: the Windows and macOS descriptions aren't kept, as nothing else of those is run. An X11 session is `WAYLAND_DISPLAY` unset and `XDG_SESSION_TYPE` not `wayland`: this build on Xwayland inside a Wayland session counts as Wayland, as CEF on Xwayland does. A choice's hover has no fade, the chosen fill does. A folder row's hover eye isn't there (Alt+click and the menu are). On Windows the window buttons are Windows 11's (`chrome::caption_button`): 46 px, the bar's height, Segoe Fluent Icons' glyphs (Segoe MDL2 Assets before build 22000), close in its red, each the system's caption button too (`WindowControlArea`), so hovering maximise shows Snap Layouts, which the web's, client area to the system, never did. They have the system's pressed state, which the web's lack (a dimmer fill; close at 90 %, its glyph at 70 %), and as font glyphs they take ClearType's colour fringes where the web's grey SVG lines don't. The title bar's right click shows a copy of the system's window menu (`chrome::win::system_menu`: GPUI's window has no `WS_CAPTION`, so the system neither shows its menu nor tracks it for it), in the system's light menus, where Chromium's is dark. On Linux a middle click's `lower` (GNOME's default) does nothing: GPUI has no way to lower a window, and Wayland no request for it. Where the window manager shows no menu for a right click, nothing shows; the web's falls back to its own Minimize, Maximize and Close.
- **Accounts:** a restored strip keeps two tabs of one repository, where the web's drops the second (only a hand-edited profile has them).
- **Writes, dialogs:** Tab reaches a dialog's checkbox and buttons, but no select. An annotated tag's message box has no resize. A clone's progress bar is drawn, not Chromium's. Create worktree's Browse… sits beside its field; the web's is an unstyled grey button a whole row wide, not copied. A press outside a dialog dropped from its button (Push's upstream panel) closes it without reaching what's under it, where the web's passes it on: the native modal's backdrop takes the press. The small forms at what was clicked (Add remote, Create worktree, Start a feature, Add submodule, a name with no row to be typed in: `ui/modal/panel.rs`, `ui/FormPanel.tsx`) take it in both, and stay open while something's typed in them.
- **Writes, questions:** a question from a write's own answer, when the menu row that began it has closed, is a
  popover (asking first, as a preview does, holds the row and arms it, as there). A linked worktree's tab moves to the main
  one rather than a twin closing. Undo's menu opens once its entries are read. Finish's and Start's radio buttons and Set up's fields are the app's, drawn alike.
- **Selecting rows:** the compare's sides and the multi list take their tooltips on the summary only, as there, without the web's keyboard path into them. The menu key opens the row's menu at its left under the row. Esc in the sidebar gives the keyboard back to the graph, the sidebar's stand-in for the web's focus leaving it (where Esc has no handler of its own).
- **Open screen:** the window's title says the Open tab rather than the last repository's. Its boxes take three columns from 1200 px wide and two below (Recent over Your repos, beside the rest), as the web's; the web's one column under 760 px has no counterpart, the window being 900 wide at least. A group of "grouped" lists scrolls with its column rather than by even shares of the height.
  Tab reaches the page's tabs, the fields, the Groups tree and the buttons over it, Recent's rows, Open directory and Clone, not the pin and remove buttons on a row, or Your repos' rows (from the keyboard, a group's menu, on the Groups tree's menu key, has Open all and Add repositories…). "Open all" opens every repository at once, a few at a time, a spinner on each tab until its own is open; the web's tabs each open once shown, as after its start, so there only the shown one has it. The directory picker doesn't start where the web's does: the portal is asked for no start (GPUI's `PathPromptOptions` has no field for one).
- **Presets:** The ghost stub's hover zone on the graph isn't there: the "⋮ N hidden" text opens the list on a press, or Enter on the row; so the list needs a press, not a hover. The reveal panel has no
  Up and Down inside it, and no keyboard of its own: the menu key and Shift+F10 open its selected row's menu from the graph's; a ⋮ row's dotted lane opens it after the same rest as the row, not at once; a fold's panel opens on a press, not a hover. It doesn't curve the merge's row into its lane. The preset button's two parts aren't Tab stops (Choose branch preset… and its shortcut open the list), so ▾ has no Enter, Space or ↓.
- **Popovers:** a press outside one of the anchored family (a question, a picker, a menu-like list) closes it and doesn't reach what's under it, where the web's lets it land; the hidden branches list lets it through, as there. The graph's header has no keyboard way to its column menu: its controls aren't stops.
- **File colours:** A dragged scope moves at once, without the slide, and so does a dragged row of Settings › Graph's Column order.
- **LFS:** the "not downloaded" notice is the diff's; a File History row's sides use the same read, so they show it too.
- **WIP and commit box:** a conflicted row's label sits under the row's hover buttons, as there. A row button whose write runs keeps the arrow: GPUI has no `progress` cursor.
- **Conflicts:** a stop that comes while its tab is in the background doesn't select that tab's WIP row; the web's (`ConflictBanner`, whose effects wait while its tab is hidden) does once the tab is shown again. It changes nothing in a tab you aren't looking at, so it's left as it is.
- **Merge tool:** the editors are the plain one under Editing below: no find (Ctrl+F does nothing there), no multiple cursors, and their right-click has Copy,
  and Paste in the output, not Monaco's whole menu. The work lives in the open tool: every way of leaving asks first, so there's no store of drafts behind it,
  it goes with the app (the web UI's goes with its window's session); coming back to a file opens where you were, as the web's, while its conflict is
  the same. An undo of a hand edit takes its region's "edited" mark back too. A hunk's checkbox and Take all aren't Tab stops: Shift+Space on a pane's line takes its
  hunk, and Take all from Current or Incoming are in the palette. The strip's thumb always shows, where Monaco's fades in on a scroll or under
  the pointer. The unsaved and stale questions are the centred popover. No fade on a line button; its + and − are icons.
- **Interactive rebase:** The action dropdown's rows have no tooltip beside them while the menu's
  on the keyboard. Start, Reset and Take all's keyboard way is the palette, not Tab. A deleted chip's and a dropped row's line is drawn over the text, a little under where Chromium's goes. A stop's
  question from Drop commit (the autostash) is a popover, as it comes after the row's menu closed. The title's chips don't truncate with an ellipsis.
- **Editing:** an editor with Monaco's keys ("The editors' keys, against Monaco"), not Monaco: no multiple cursors, no
  suggestions, no blink; Up and Down go by logical line, and so do Home and End in wrapped text. Colours catch up 120 ms after typing. A press on a removed line doesn't
  move the caret. An inline selection can take removed lines too.
- **WIP drafts** are kept by the worktree's path alone (`drafts.json`), so a removed worktree's draft goes when a graph
  read stops listing it, not, as the web's `pruneWipDrafts`, every draft of the repository's that no listed worktree has:
  a worktree removed while GitVolt wasn't running keeps its draft.
- **Activity log:** Requests and Actions are the web's: the filter, Failed only, count, Copy all and Copy entry, rows that
  open (a failure's at once) on a request's git commands or an action's error. An action's time and outcome are its
  run's, then the write it sent's, if any: a failure the view reports by itself, not through a write, stays ok. The performance overlay counts the frames GPUI drew, so an idle window shows 0 fps where the web's `requestAnimationFrame` loop counts every vsync, and "dropped" is a frame whose render and draw took over 20 ms. Commands has the web's filter, Hide reads, Failed only, count and Copy all; it and Requests are read again every second
while they show, as the web's. This build's log files are in its own cache folder (`gitvolt-gpui/logs`; a package build's are GitVolt's, `gitvolt/logs`), with Debug logging and Logs folder on them. Actions lists commands and context-menu rows (a row that runs a command is that command's entry).
- **Rendered Markdown:** raw HTML goes through a small parser rather than Chromium's: no adoption agency, only text is fostered out of a table, about 110 named entities, a nesting limit of 100 (Chromium's is 512, and past it they both flatten). `rowspan` is ignored, `ruby` is inline, a picture's `align` doesn't float. Footnotes number across the whole file, where the web's chunks each start again, and no margin breaks at a chunk's end. A checkbox and the disclosure triangle are drawn alike, the focus ring is near; emoji and ↩ come from the system's fonts, a little different in their advances. Positions are within a pixel of Chromium's after a scroll (its scroll snapping), the pane's content 0.19 px off. Find doesn't look in rendered text. `<video>` in Markdown is a box that opens the page or Open in; the `@user` hover card and the flavour by forge come with the forge views. A selection across blocks is by the text's order. A suggestion whose diff takes over 1.5 s shows its old lines out and the new ones in, where the web's takes as long as it needs, on a thread it holds.
- **Markdown field:** no resize handle on the textarea; compared against the web's styles and markup injected into a CEF page, as a forge view needs a forge.
- **The forge (`src/forge`):** every view here was compared with the web UI in Playwright's Chromium (the engine the e2e runs on, at the same viewport) on the e2e bundle against the fake forge, by `tools/forgeref.mjs`, not with the CEF build, which can't be pointed at one. Headless hides its scrollbars. Compared by image: Accounts (add, connected), the sidebar's section and badges, the MR/PR view on GitLab, Submit review and the cards, Add remote's forks, Create on GitHub. Not compared: Create stack MRs, the Stack panel, the reaction picker's search, GitHub's and Forgejo's MR/PR views (looked at, no reference beside them). None against a real forge.
  - Rendered bodies are `crate::md`'s, with its differences above. The text gutter of a commented diff is 98 px wide against Monaco's 116; a card is a block over a blank row of the scroller, not a Monaco zone. Comments on a rendered Markdown diff's blocks aren't here: its source view takes them.
  - A suggestion's Apply is at the end of its caption, as the web's, laid over the rendered body where the body's layout put the block (`MdView::set_heads`); lines that moved since say so on the click, not by greying it first. In a pending comment's preview a suggestion shows only what it adds.
  - Tab in a flyout and on review cards walks the controls in view by a ring, and Enter or Space presses the one it's on, instead of moving real focus; PageUp and PageDown scroll, so what's out of view is a page away.
  - Create's Template asking to replace edited text says so in a toast, and choosing it again replaces it. Create stack MRs is a modal, as the web's. Push stack's server warnings inside the after-merge flow show in its own toast only for that moment.
  - An MR/PR card's long title wraps beside its state chip, where the web's runs on under it.
  - The + Add search takes the wheel, as every anchored popover here takes a press outside ("Popovers"), so the flyout
    doesn't scroll under it and the web's closing when its button moves has nothing to follow; a window resize closes
    it, as there. "Rate limited until" is a 24-hour time, where the web's follows the locale.
  - Keyring: this build keeps forge tokens under the service `gitvolt-gpui` in the system keyring, and never touches the app's `gitvolt` entries; the packaged app (GitVolt itself) and the preview use `gitvolt`'s. Only `GITVOLT_TEST_FORGE` or a scripted run takes the file store, in its own data folder. A token that did land in a file is told what secures it on that system: Windows Credential Manager, the macOS login keychain, or a Secret Service on Linux; the web gives Linux's advice everywhere.
- **Lightbox:** no video; above 100% it's smooth rather than pixelated; a wheel notch steps once, whatever its size.
- **Mermaid:** side by side with CEF the web's diagrams fill the column too, so the size is as there; a small diagram is scaled more here, as the crate lays it out narrower (a box 308 px wide with a larger label against the web's 373). The layout and shapes are that crate's, not mermaid.js's: rounded corners, no glow, thicker arrows, different spacing, DejaVu or the system's font rather than `trebuchet ms`. It's more forgiving: a sequence line with no target draws where mermaid.js says it's an error. The picture is drawn once at the column's width, up to 4×, so a pane widened later keeps its width; each diagram is drawn in turn from the top rather than as it comes near the view, the first after about 700 ms (the worker's fonts). One diagram's timeout gives up on the rest of that file, which stay as source, as do a file's diagrams past its 256th. The error line doesn't wrap, and isn't selectable.
- **PDF:** no text layer, so no selecting, copying or finding in a page. No form widgets or annotations but what `hayro` draws, and encrypted files with a user password say so, as the web's. After switching from Diff to File View the web's Fit width stays at 100% until a resize (a measure that comes too soon there); here it fits at once. A page that fails stays blank paper, as there, but a worker that's died fails its whole side, with the error.
- **Sounds and videos:** a sound plays no Opus, and one sound plays at a time. Its controls (Play, the time, the bar, the volume and ⋮'s Playback speed) take the pointer only: none is a Tab stop, so no key plays, seeks or sets the volume, where Chromium's `<audio controls>` has Tab, Space and the arrows. A video's controls have no full-screen button (so the volume sits where Chromium's full-screen is), their volume slider opens on the pointer as the audio panel's does (Chromium's video panel opens none at this width), ⋮ has only Playback speed and opens below the button (Chromium's has Download and Picture in picture too, over the picture), and the time's digits are this build's UI font (3 px narrower over `0:00 / 0:04`); they don't hide after a while of playing under a still pointer, and the video isn't a Tab stop (Space doesn't play it). The box sits 1-2 device px higher than Chromium's. Without libmpv a video never plays in the pane and has no first frame: Play in the system player hands it over. An MP4 or QuickTime's H.264 or HEVC note is the web's words; with libmpv those play here, where stock Chromium can't. The header's details are an addition, which the web's player doesn't show. A WebM says no codec. A video's zoom is the web's (Fit, the slider, the %, Ctrl+wheel, both sides at one zoom, a drag panning past the pane), its frames drawn no larger than the video's own size and scaled up as they're painted, smooth where the web's is too; the lightbox has no video, so there's no zoom in a viewer, and a body's video plays at its own size there as on the web.
- **Fonts:** WOFF2 isn't read: its tables are one Brotli stream with transforms of their own, so the pane says the font couldn't be loaded. Glyphs are outlines without hinting, a little lighter than Chromium's at small sizes. The samples have no colour-font or variable axes support, beyond the default instance, and no shaping: a pangram in Latin needs none.
- **Toolbar buttons of a PDF, video or font** aren't Tab stops, like the image diff's buttons. Their keyboard way is Ctrl+= Ctrl+- Ctrl+0 for the zoom, and Show hex in the palette. A font's pane scrolls across by the wheel or its bar only.
- **Credentials:** a password field shows stars rather than the browser's dots.
- **Text:** advances are whole pixels, as Chromium's on Linux at a device scale of 1 (`src/glyphs.rs`, round each glyph's own advance FreeType's way, add its kerning, round again, as Blink's `RoundHarfBuzzBufferPositions`): 319 of 320 measured widths (8 strings, 10 sizes, 4 weights) equal CEF's, where 41 of 320 did before, and the one left is 3 px on a line of kerning pairs at 12.5 px. A long line at 13 px is 494 px in both (it was 507). Glyphs are still GPUI's rasterizing, not Skia's: a stem can fall on another pixel. A page zoom turned the grid on too, in device pixels, but CEF 1.8.1 places glyphs to a quarter of a device pixel at a zoom of 120% on a display at 100%, as at a display's 120%: snapped, the toolbar's "REPOSITORY" was 1.7 px short and "BRANCH" read "B RANCH". Only a display at 100% with no zoom has the grid now, and GPUI's Linux rasterizer, which divided a glyph's subpixel offset by the scale a second time (up to an eighth of a pixel off at 120%), is asked for it at its device size (`in_device_pixels`). Measured in the verify container (Xvfb, Ubuntu Light 11, `gpui-verify-6/kerning`), CEF 1.8.1 rounds no advances at a display's 100% either: ten graph rows are the unrounded widths to the pixel, with Ubuntu and with Noto Sans, under hintslight, hintfull or no XSETTINGS, where the grid makes them 1-4 px narrower. That contradicts the 319 of 320 above, measured before; until it's measured again on a real desktop, the grid stays at 100%.
- **Diff:** on opening a file the first change is about 14 px lower than Monaco's (F7 lands on the same pixel); the removed side's
  number column isn't tinted beside an added line; the toolbar stays one row when it's too narrow
  instead of wrapping. Monaco's taller hidden-lines row is its 24 px here too. A file still loading after 150 ms gets
  the header's line as the web's is with reduced motion, still (as "Loading all files"), and Loading… after 300 ms in an
  empty body: the web holds the last file shown until then. Monaco's copy menu of a removed block (Copy deleted or
  changed lines, and the line's) opens on a click of the line's − in Inline and Hunk, where Monaco's opens from a
  lightbulb it shows at the margin's right while the block is hovered.
- **Embedded languages** load as a grammar names them. Shiki leaves a lazy one plain until it's been
  loaded, which depends on what was opened before: a Markdown fence is coloured here from the start.
- **Blame** from Diff View opens on Changes, with the toggle off, as the web UI does.
- **Images:** AVIF isn't decoded; a GIF shows its first frame; an SVG draws through `usvg`, not Chromium;
  a side over 4096 px holds a smaller copy, and above 100% stays smooth where the crisp copy would pass
  that; zooming out samples linearly. The right-click menu's Copy Image copies the copy held, so a side over 4096 px
  is copied at that size. The background pick lasts the session. As in the web UI, the wheel zooms only with Ctrl,
  and the Zoom, Opacity and Amplify sliders and the swipe handle are Tab stops with a range input's keys (←/→, ↑/↓,
  Page Up/Down, Home, End; the handle ←/→ 5% and Enter back to the middle); the slider's ring is the app's focus
  colour, 2 px round its box.
- **Hex:** the panes don't select or copy, and have no find.
- **Open in:** the diff toolbar's split button isn't a Tab stop (none of that toolbar is), so ↓ on its toggle doesn't open the list; stored versions' copies go in a `gitvolt-gpui` cache folder of their own (GitVolt's in a package build).
- **File list:** "Loading all files" is the web's line as it is with reduced motion, still, not
  its sweep: an animation here repaints the whole window at the display's rate while it runs. A folder row's name is
  known to be cut off from the frame before (the box it was laid out in), so its full-path tooltip comes with the next
  pointer move after the panel first draws.
- **Text fields:** the caret blinks ten times after it moves or the field takes the keyboard, then stays lit, since an idle app costs nothing; Chromium's blinks for as long as the field has focus. Spell check skips more than Chromium: anything with a digit (`abc123`, a hash), `camelCase`, file names, paths, `#tags`, `:emoji:` codes, e-mail addresses, code spans and fenced blocks, which Chromium marks when they aren't words; it skips URLs, `snake_case` and @mentions as Chromium does. Chromium marks a new line's first word after half a second even with the caret in it; here it waits for the caret to leave, as Chromium does on a line's other words. A field restored with text (a draft) is checked when it draws, where Chromium waits for it to be focused. The right-click menu is the app's (its look, an empty icon column), not Chromium's; it has Remove from dictionary on an added word, which Chromium on Linux doesn't offer (only its settings page, which the CEF build can't open), and not Paste as plain text (a field here has no rich text), Undo and Redo, Spell check (Check spelling while typing) or Writing Direction. Copy and Cut do nothing in a password field, as in Chromium.
- **Icons:** drawn from GPUI's 2× mask, so about 10% heavier in mean coverage than Skia's at small sizes (the bell's 57.8 against 52.3). Text isn't: its ink is within 1% (94.0 against 92.7), LCD on both.
- **Wrapping:** GPUI breaks before any non-word character (`Ctrl\n+-`), where a browser follows UAX #14; a wrapped description hangs its trailing space as a browser does (`ui::hanging`), elsewhere a last word within a space of the edge goes to the next line.
- **The wheel:** a notch moves at once by default. Settings › Appearance › Smooth scrolling glides it into place over 120 ms, easing out, as Chromium's and Monaco's do (`ui/wheel.rs`): one listener at the window's root takes the notch and sends it on as smaller scrolls over the next frames, so every scrolled view glides with nothing of its own, asking for frames only while one is on its way; a notch over something whose wheel steps (a focused number field, a colour slider, the lightbox) goes through whole, as does Ctrl+wheel. A notch while one is still on its way (the wheel spun) carries on from that glide's speed, so a spin neither jumps nor stutters; one the other way turns it around. Only a stepped wheel's whole notches glide: a high-resolution wheel (a free-spinning one, Logitech's MX) gives eighths of a notch or less, many a frame, and those go through as they come, as Chromium and Firefox take them, until the wheel has rested a second. A touchpad is left as it is, through X11 too, where GPUI gives its scrolling as fractions of lines, as a high-resolution wheel's. macOS gives a mouse's wheel as lines the system has accelerated: those that come as fractions go through too (not tried on a Mac). In the web UI the setting is Monaco's `smoothScrolling`, which also eases a page key's jump in an editor; the page's other lists scroll as the browser does, which smooths a notch itself whatever the setting. Through X11 (not the desktop's Wayland), GPUI's client learns a device's position from its first event after the pointer enters, so that first notch doesn't move anything.
- **Spinners** turn at 30 frames a second, not the display's, and are drawn over the app rather than in it, so a shade over one hides it instead of dimming it. A running pipeline's icon turns again: 3.1% of a core under X11 and 2.1% on Wayland, on a 60 Hz output, where a frame of the whole window at the display's rate took 18% (67% was seen at 144 Hz); the layer's rate doesn't follow the display's.
- **Dragging a graph header** moves as a tab's drag does (`ui/lift.rs`, shared with the tab strip). A frame of it is one of the
  whole window, as every drag's here: laid out and painted in 0.77 ms (a 1600×900 window, release build on Windows, a test's
  frames, so without shaping text). Drawn over the cached app, as the spinners are, it took 0.09 ms, but laid out on its own
  the header rounds differently at a fractional scale: at 125 % its text moved by a device pixel as a drag began and ended.
  The web's transforms leave the rows alone.
- **A deleted repository** leaves its tab showing what it last read: the next action's error says so (`failed to run git`), there's no banner, as the web's code has none either (read, not run side by side). A file deleted while it's open stays open until the next click.
- **Accessibility:** GPUI at this rev has AccessKit (`.role(..)`, `.aria_label(..)`, AT-SPI on Linux). Roles are on buttons (the shared control, the toolbar, the window's), tabs and their list, graph rows, sidebar rows, dialogs, menus, settings' switches and selects. Not on fields, a menu's rows, file rows, the forge's and the merge tool's controls. Never run under a screen reader: the nested compositor has no AT-SPI bus, so this is only that it builds and no flow breaks.
- **Primary selection:** a selection in a diff, a merge editor or rendered Markdown becomes the primary one, and a field, an editable diff and the merge output take it with the middle button.
- **An editable diff's old side** in Split selects and copies, and keeps the keyboard off the editor, as Monaco's
  read-only original editor (`gpui-verify-6/split-old-side`): a press or a drag there selects on that side, the new
  side's caret isn't drawn and typing changes nothing, until a press on the new side; each side shows its own current
  line. Typing there doesn't bring up Monaco's "Cannot edit in read-only editor" hint.
- **A folder dialog** needs the desktop portal; without one it says so in a toast, where Chromium falls back to GTK's.
- **Tooltips and cards** show whole at once ("Tooltips" above). A card takes no pointer: nothing floats that the
  pointer can enter.
- **Menus:** a row's highlight doesn't fade in (the web UI's 50 ms). The Open in dropdown in the diff's toolbar is still its own menu, without
  press, drag and release; the same list in a file's right-click menu is the shared one. A menu's note row is told its line count.
- **Opacity:** `opacity` in GPUI is per quad and glyph, not the group's as in Chromium: a dimmed control's border and text sit over its own dimmed ground, a little brighter than the web's. A disabled Clone is mixed by hand to match; plain disabled buttons aren't.
- **Reduced motion:** the system's setting is read once, at start (GNOME's `enable-animations` or GTK's `settings.ini`, Windows' client area animation, macOS' Reduce motion), as Chromium reads it for `prefers-reduced-motion`; a change while the app runs isn't seen. The tab strip's slides follow it; the spinners, progress lines and toasts' slide don't yet.
- **Chips:** a branch drag held at the rows' edge scrolls them a step every 16 ms, not on the display's frames. The SHA's copy has no `Copy failed`: GPUI's clipboard write reports nothing.
- **Graph:** a graph with too many lanes for its default width shows the collapse zone sooner than it would. No lane scrollbar under a clipped Graph column; a Branch/Tag column at its minimum shows chips as they fit rather than their icons alone. Column resizers and the sidebar's panel dividers are for the mouse, not the arrow keys (the commit/files and Unstaged/Staged splits are stops that take ↑/↓, Home, End and Enter, as the web's). The SHA shows six characters however wide its column.
- **Settings:** the live preview on the theme page is a small drawing of the same tokens, not the graph's own rows and canvas. A press outside the colour picker commits and doesn't also reach what's under it. The Reading rows store and show their values, and take effect with the Markdown views; the forge rows (Merge requests target, Update an MR's branch by, From your forge accounts) likewise store only. Search folds Latin accents by a table, not Unicode's NFD. A deep link focuses the row's control where it's a field, a switch, a select, a button or a font picker, else the dialog. Tab reaches the fields, switches and selects of a page, the theme cards (one stop, a radio group: the arrows, Home and End move, Space or Enter chooses) and Paste a theme, the graph lanes, the presets', rules' and file colours' grips (Alt+↑/↓ there, Alt+←/→ on a lane, moves it, the keyboard going with it), a file colour's tint swatches, Edit mode, the floating editor's own ring (its bar, where Alt+an arrow moves it, Done, the find box), the add strip's buttons, a row's ↺ (restoring puts the keyboard on its control), the font pickers (↓, ↑ or a letter opens one, Page Up/Down go ten rows), the buttons (Open page, Manage accounts, Open logs folder, Reset all settings…, Choose…, Add, the git flow one, a preset's Duplicate, Copy as JSON and Delete preset), + New scope and the search's Open page links; a Custom control's other buttons (the strip's Copy, Export and Delete, a preset row's name and tick, a scope's name, chips and ✕, a swatch that opens the colour picker) aren't stops, and Alt+↑/↓ moves an item from whatever in it has the keyboard, as the web's.
- **Themes:** an active indent guide isn't drawn in its own colour (the diff never drew one).
- **Tabs:** the chip's line is drawn per tab, so in a slide it follows each one rather than easing as one; the strip takes the keyboard from a press on a tab or a chip only, as its tabs and chips aren't Tab stops; a wheel scrolls the strip at once, without its glide, unless Smooth scrolling is on. Position isn't restored (Wayland doesn't let a client), only size and maximized.
- **Tabs' restore:** a tab whose repository can't be opened any more stays in the strip and the profile, on the Open screen saying why, where the web's stays with an error in the graph's place.
- **Palette:** an action that isn't ported is listed and says so when picked.
- **Go to:** a forge page reads the forge project of a tab not shown yet that has a remote on its host, as the web's does; `group/other!12` goes by the tabs whose project is read already. An absolute path knows a tab's linked worktrees once its graph is loaded; before, only the worktree it shows.
- **Find:** a full hash outside the loaded window says so rather than loading until it appears. In a file
  it's Monaco's widget, drawn alike, with its case, word, regex and in-selection toggles; a pattern is the `regex` crate's, not JavaScript's; no replace row.
- **Commit:** the message's URLs and MR/PR references aren't links in its text (it's selectable text); its `Open !12`
  buttons under it are there, as the web's. The signature is its icon with a tooltip, not the badge's card (a Tab stop, whose tooltip the keyboard shows too; the pointer can't go into it to select its text); a parent that isn't loaded says so instead of
  loading more of the graph.

## Better than the web UI, on purpose

Kept as they are; an audit against the web UI shouldn't count them as gaps:

- **Tables:** File View's table has no row cap. The web's (`table/limits.ts`, `maxGridRows`: "Over N rows at this text
  size") is Chromium's: an element lays out at most about 33,000,000 px, and its grid would cut its last rows off past
  that. This build's list draws only the rows in view, so it has no such limit; the 8 MB and 500-column limits are the
  web's, as are the table diff's 50,000 rows. A CSV or TSV diff with thousands of changes shows as a table where CEF
  1.8.1 shows its source ("Too many changes to line up by row"): both give up lining rows up after 750 ms, and this
  build's row diff finishes inside that where the web's JavaScript doesn't.
- **A rendered diff's bars:** a changed block's bar shows on the old side of a large split diff too. CEF 1.8.1's is cut
  off there: the diff renders in chunks under `content-visibility: auto`, which clips what hangs out of a chunk, and the
  old column's bar sits 12 px left of it; a small diff, in no chunk, shows it as this build does at any size.
- **Background fetches across tabs:** at most two run at once (`feedback/schedule.rs`, `MAX_BACKGROUND_FETCHES`); the
  shown tab's waits for one to end. The web has no such cap: it is the demo's and the e2e suite's, where a fetch is
  local, and its switch settle already keeps tab stepping from starting one per tab.
- **The performance overlay** has a line more than the web's: the process's CPU and resident memory (Linux), read with
  the frames every 500 ms while it's on.
- **Videos:** with libmpv installed, H.264 and HEVC videos (an MP4's, a QuickTime's) play in the pane, where stock
  Chromium has no decoder for them and shows its note; and the media header shows a video's length, picture size and
  codec, which the web's player doesn't ("Sounds and videos" above).
- **Ctrl+= Ctrl+- Ctrl+0 on an open PDF** (the file view has the keyboard) zoom the PDF, as its slider and Ctrl+wheel
  do, and the Keyboard Shortcuts panel lists them; the web's PDF has no keys of its own, so there they zoom the app.
- **Background tabs stay watched:** every tab's repository is watched from its opening, so its status cache stays
  current, but a change in it only marks a background tab to read again: its graph, sidebar and WIP lists are read
  when it's shown, from that cache, with no watch to set up first. A start opens the shown tab first, alone, and the
  others behind it four at a time (their watches two at a time, after the shown one's), each in the strip as it opens
  and read only once shown, as the web's restored tabs are. The web watches only the shown tab (`RepoTab.tsx`, under
  `<Activity>`), and a tab shown again refreshes after its watch is back up: a first pass that runs `git status` in
  every worktree of its repository each time. Measured on 20 tabs, four on a repository with 8 worktrees and 23,000
  folders (release build, 4 CPUs): setting that watch up and its first pass take about 3.5 s there, where a change in
  a background tab's repository now costs the watcher's own read (130 to 150 ms of CPU, from 280 to 310 when its tab
  reloaded); the start shows the graph in 3.9 s, from 4.3 to 5.3 s.
- **Go to a pasted folder** whose only child is a folder finds it on the row they share (`a/b` for `a`); the web's
  looks for a row of its own and drops the paste.
- **Find in graph (Ctrl+F) while the rebase editor shows** does nothing: the editor stands in the graph's place, and
  the web's opens its find box there hidden.
- **The sidebar beside an open file:** over a file (or File History), Ctrl+B opens the whole sidebar beside it, and
  again folds it back to the strip; the file stays. The web's Ctrl+B there leaves the file for the graph, as the strip's
  chevron and its panel icons do in both. A file can be read with the branches and remotes in view, and the key that
  folds the sidebar never closes what's open.
- **Enter in the graph's WIP summary** gives the keyboard back to the graph, as Esc does in both: the next arrow moves
  the selection. The web's Enter only blurs the field, and the next key lands on the page, where the graph's arrows don't
  reach until the graph has focus again.
- **View all files** is each tab's own, the commits' and the WIP's, carried from commit to commit in that tab. The web's
  is one for the whole session (`fileListPrefs.ts`), so turning it on in one repository's tab reads every other tab's
  whole tree when it shows, a large repository's too.
- **Closing a tab with unsaved edits in the background** (its ✕, a middle click, the tab menu's, a group's) shows it
  and asks with Save too: each tab keeps its open file's editor. The web's has one editor, the shown tab's, so for a
  hidden one it offers only Discard edits.
- **A page's Open in browser** opens it in the system's default app, its Open With chooser where there's none: one
  click to the browser, and on macOS too, which has no chooser. The web's opens the chooser every time, and has no
  button where the system has none. With neither (an opener list that couldn't be read), the button says "There's no
  app to open it with".
- **A forge token kept in a file** (Settings › Accounts) says how to secure it on this system: Windows Credential
  Manager, the login keychain on macOS, a Secret Service on Linux. The web's gives Linux's advice everywhere.
- **The Keyboard Shortcuts panel's scroll bar** keeps its lane's room whether it shows or not: the rows never move
  over for it, as the bar comes a frame after the list's first layout, nor back when a filter leaves too few to scroll.
  The web's `overflow: auto` lane comes and goes with the filter, and its rows widen and narrow with it.
- **A tab's whitespace mark** (Show whitespace) is an arrow across the tab's whole width, on whole device pixels.
  Monaco 0.57's (`whitespace.ts`, `_renderArrow`) is a space wide at the tab's start, with no option to widen it. The
  caret is the same in both: never inside a tab, a press in one going to its nearer edge.
- **A repository on another machine** (docs/decisions/remote-agent.md): the Open screen's Remote section opens one
  over SSH or in a Docker or Podman container, served by GitVolt's agent there (`open/remote.rs`, `backend.rs`), with
  its connections' reconnect, Close connection and Recent connections; Settings › Diffs and editors has its preview
  limit ("Largest preview loaded by itself", `remotePreviewKb`), and Settings › Remote repositories the opt-in's
  switch and the agents kept, which the web UI has no page for. The web UI can't start ssh or docker: it runs over
  the harness or the demo, so its Remote section shows the desktop's opt-in explanation, shortened (what it is and
  three of its five points, the same words), then "Open remote repository…" disabled with "Desktop app only…",
  its `file.openRemote` opens the Open screen, and the setting's default is in its state only to keep the two
  settings types one. Both draw the section as the same box, captioned Remote, between Clone and Your repos; only
  the desktop's holds the form, its agent's options folded under "Agent options" and Recent connections below a rule.
  What only a remote tab has, the web UI has no place for: a credential prompt saying which machine asks
  ("build-01 asks:"), the MR section asking "Use your GitLab account for group/project on build-01?" before the
  forge hears of a remote repository's project (`forge.useAccountRemote` in Ctrl+P too), and after a restart the
  tab's page with Connect (`open/remote/waiting.rs`). The web UI keeps such a tab in the profile as it is.

## Dependency

GPUI comes from [zed-industries/gpui](https://github.com/zed-industries/gpui), its own repository since 2026-12-09
(gpui.rs): Zed's history of its crates was split out (the commits that touched them, rewritten, so no hash matches
Zed's; the crates of Zed's `v1.27.0` are its `de97311`), and since then it has its own workspace, CI, AGENTS.md and
CONTRIBUTING.md (a CLA, a PR template, release note fragments in `release_notes/`), and crates.io releases cut from `main` by a job in
Zed's repository (0.3.0 on 2026-12-09; the next is 0.4.0). Its crates were renamed for crates.io: `gpui_linux`,
`gpui_windows`, `gpui_macos`, `gpui_apple`, `gpui_ios` and `gpui_web` are `gpui_platform_*`, `gpui_wgpu` is
`gpui_renderer_wgpu`, D3D11 and Metal have renderer crates of their own, `scheduler` is `gpui_scheduler`, and
`collections` and `ztracing` are gone. Every crate is Apache-2.0 with its own `LICENSE-APACHE`. GitVolt pins a revision
of a fork, because crates.io's releases trail `main` by weeks and the patches below aren't upstream: `gpui`,
`gpui_platform` and, for the Linux tests, `gpui_renderer_wgpu`, one revision for all three. GPUI follows the latest
stable Rust, so `gitvolt-gpui` needs 1.100 (`rust-version`).

What moving from Zed v1.27.0 to GPUI's `main` of 2026-12-17 (`439fa28`, 430 commits later) changed in GitVolt: a window
opens in a task (`App::open_window` returns a `Task`; tests wait for it with `Opened::opened`), `WindowParams::bounds`
is `window_bounds` (the zoom scales whichever state it carries), `PlatformWindow::draw` returns a `DrawOutcome`,
`Element` types get `IntoElement` from a blanket impl, `FontFeatures` holds parsed `FontFeatureTag`s (the letter
spacing's `ltsp`), `ShapedGlyphs` hands its glyphs out only as a `Vec` (`glyphs::round_advances`), paths are built with
`PathBuilder`, a screenshot is a `BgraImage`, and `SvgRenderer` takes the text system. `zoom::Zoomed` and `ZoomWindow`
delegate the trait methods that came with it (menus through `install_menus`, the text scale, native views,
`set_bounds`, corner radii, debug state) and lost screen capture. GPUI draws a box with a border or round corners as
its inside and the strips around it, each the whole quad clipped to its part, so the tests that look a box up in a
frame's quads take them together (`visual::visible_box`). The pixel tier's goldens moved by a device pixel where a
control follows or ends with text (the MR card's buttons, the reveal menu's segments, a chip's icons, the merge tool's
buttons): a text's box is its shaped width now (below), not the next whole pixel; looked at one by one, nothing else
moved, and they were rewritten. `zoom::Zoomed` hadn't passed `request_activation_token` on, so the core never got a
token and an editor GitVolt opened stayed behind its window on GNOME; it does now. GPUI's `SvgRenderer` no longer resolves an `href` that isn't a `data:` URI (gpui#571), so the reason
for `src/svg.rs` is gone: it stays, on resvg 0.46 next to GPUI's 0.51, until it's removed or moved to 0.51's
resolvers. The tree also carries GPUI's zbus 6 (its portals) next to the core's 5, and md-5 0.11 next to the spell
check's 0.10, whose digest prints with `{:x}`. Moving on to `2dabead` (the same day) changed less: `sprite_atlas` returns
an `Rc` (the atlas stays on the renderer's thread, gpui#741), which `ZoomWindow` passes on, and the activation token
comes as an `ActivationToken`; no golden moved.

Zed's `editor`, `multi_buffer`, `language`, `markdown` and `ui` are GPL, so GitVolt can't use them; the diff editor has
to be its own. `image` (MIT/Apache) is in the lockfile through gpui. `spellbook` (MPL-2.0, unmodified:
docs/licensing.md) checks spelling; its `hashbrown` and `foldhash` were in the lockfile, and `md-5` reads the CEF
build's custom dictionary's checksum. Every crate the binary links on Linux is under an allowed license, checked by
`cargo about generate --offline --locked --fail -c about.toml -m crates/gitvolt-gpui/Cargo.toml` (cargo-about 0.9.2,
under `target/bench/work/tools`; `just licenses` runs it): on GPUI's `439fa28`, nothing refused on 652 crates (561
MIT, 29 Apache-2.0, 23 Unicode-3.0, 13 BSD-3-Clause, 13 MPL-2.0 (`option-ext`, `uluru`, `spellbook` and Symphonia's
ten: the allow-list's weak, file-level copyleft), 6 ISC, 3 Zlib, 2 CC0-1.0, 1 BSD-2-Clause, 1 CDLA-Permissive-2.0). No copyleft is chosen: the only GPL in an expression is
`self_cell`'s `Apache-2.0 OR GPL-2.0-only`, used as Apache-2.0. GPUI's workspace sets `publish = false` (the release
job writes publishable manifests), so `about.toml`'s `private = { ignore = true }` leaves its crates out and
`scripts/licenses.sh` adds them back from `cargo metadata`, each with the `LICENSE-APACHE` beside its manifest. Its
packages ship `scripts/licenses-gpui.sh`'s notices, made for the platform built on ("Packages and updates").

### GPUI, patched

Every GPUI crate comes from the `gitvolt/main` branch of GitVoltApp/gpui, a fork of zed-industries/gpui, at the
revision in `crates/gitvolt-gpui/Cargo.toml`. The branch is GPUI's `main` at
[`2dabead`](https://github.com/zed-industries/gpui/commit/2dabeada) (2026-12-17) and seven commits, the first six each
the commit of an upstream pull request as it is on its `pr/*` branch, with its tests and release note fragment. The tag
`gitvolt/2026-12-17` keeps the branch's earlier tip (`acab24fe`, on `439fa28`) fetchable for the commits that pin it. `main` rather than the 0.3.0 tag: 0.3.0
is a release-only commit off `main` of 2026-12-09, the pull requests go against `main`, and `main` moves under CI with a merge queue. GPUI took
none of the seven patches GitVolt had on Zed v1.27.0; it made one unnecessary, the rest were ported:

- `gpui`: `TestAppContext::build_with_assets` (a text system, an asset source and a headless renderer) and
  `Window::rendered_scene` under `test-support` as well as `bench-support`. Test-only; it's what "What a frame paints,
  tested" and the pixel tier stand on. Ported as it was, with a test.
- `gpui`: `App::request_activation_token`, an xdg-activation token for the latest press, for a program the app
  starts (Wayland; `None` elsewhere), as an `ActivationToken` read with `as_str`. Reworked onto `SerialTracker::activation_context` and a `PendingActivation::Token`,
  which GPUI added for its own `open_uri` since v1.27.0. A public API: upstream wants it discussed first.
- `gpui_platform_linux`: an idle X11 window's refresh timer parks after four ticks that asked for no frame, and
  `schedule_frame`, `frame_waker` (which X11 now implements) or `request_redraw` wakes it; 65 wakeups a second to none
  (see "Fixed, idle work behind an ignored file" above). Applied as it was, with a test. Upstream, gpui#504 asks for
  zed#67988's PresentNotifyMSC pacing, which would replace it; gpui#714, in the base, pauses minimized windows.
  A redraw the window asks for itself counts as a request too. The renderer presents on an X11 connection of its own:
  Mesa's swapchain thread reads the one it's given while a frame is unconfirmed, and took clicks from the event loop's,
  which the timer used to hide (gpui#744; with the compositor stalled and the CPU busy, 61 of 80 clicks came late, and
  none since).
- `gpui`: layout at 1/64 device px. Lengths, stretched roots and measured baselines round to 1/64, measured leaves up
  to it (keeping gpui#527's rule that a leaf given what it asked for still fits), borders keep whole pixels, edges are
  still snapped, and `layout_as_root` returns the size as laid out, so a uniform list stacks rows 33.6 apart at 120 %.
  Since gpui#527 text leaves its rounding to the layout, so with this a text's box is its shaped width to 1/64 at
  every scale, as Chromium's, where on Zed's tree it grew to the next whole logical pixel: the MR card's toggle test
  now checks the laid-out widths, not the rounded-up ones the bar decides what fits with.
- `gpui`: a line's baseline as Blink places it: ascent and descent rounded to device pixels, the half-leading floored.
  `LineLayout::baseline_offset` takes the scale factor, so `items_baseline` (new upstream) aligns on the same baseline
  that's painted.
- `gpui_renderer_wgpu`: colour emoji, as a browser picks the font. A grapheme that asks for emoji presentation goes to
  the first font of the run that maps it to a colour glyph, else to the system's colour emoji font after the run's
  fallbacks; any other skips a fallback's colour glyphs, so "dev ↔ origin/dev" keeps a text arrow, while the primary
  font keeps whatever it maps, since the application chose it. Reworked onto GPUI's per-glyph
  colour detection (`FontFaceInfo::is_color_glyph`), which replaced the font-name check; faces without Latin letters
  now load as fallbacks upstream (gpui#471), which was the other half of the old patch.
- `gpui_renderer_wgpu`: a face without Latin letters can lead a font that has fallbacks, as a CSS list can, so the
  settings' preview of "Noto Color Emoji" draws as Chromium's (its digits and spaces from the emoji face, the letters
  from the fallbacks). GitVolt's fork only: `em_width` and `em_advance` then
  fail for such a font, which GitVolt never measures but an editor would.

Dropped: v1.27.0's variable fonts at the weight asked for. GPUI's cosmic-text system draws a variable face at any
weight on its axis, and fallback faces at the weight asked for (gpui#313, gpui#359), which covers Ubuntu 26.04's
`[wdth,wght]` files.

To move to a newer GPUI: rebase `gitvolt/main` onto zed-industries/gpui's `main`, push it, and set the revision in
`crates/gitvolt-gpui/Cargo.toml` (all three entries). A commit upstream has merged drops out of the rebase; once all
have, point back at zed-industries/gpui. `cargo update` then may need `-p` for crates GitVolt shares with it (the move
to `439fa28` needed `async-task`, `async-process`, `async-io`, `async-channel` and `tokio`). Upstream pull requests go
to zed-industries/gpui, one commit each.

`assets/generate.mjs` makes what's embedded from the web UI's npm packages, so both draw the same:
252 grammars (1.9 MB gzipped: the 233 `ui/src/diff/shikiLanguages.ts` keeps for their licenses, and the
internal ones Shiki loads with them for injections), the theme and the icons. The fonts are their projects' own releases,
unchanged (`assets/fonts`): JetBrains Mono 2.304's regular, italic, bold and bold italic (OFL-1.1; 1.1 MB, where the Latin
subsets of the web's package were 230 KB, so Cyrillic, Greek, Latin Extended and Vietnamese are its own, as on the web),
and Ubuntu Sans 1.006 in the UI's weights (Ubuntu-font-1.0; 2.6 MB), whose licence a subset would break.

The Markdown round added `pulldown-cmark` (MIT), `toml` (MIT/Apache), `yaml-rust2` (MIT/Apache), `hayro` (Apache/MIT), `mermaid-rs-renderer` (MIT) and, already in the lockfile through gpui, `ttf-parser` and `unicode-linebreak`; every new crate under them is MIT, Apache-2.0 or BSD-3-Clause (`cargo metadata` against `about.toml`). The release binary went from 101 MB to 115 MB with `hayro` and `mermaid-rs-renderer`.

## Measurements

### What the CEF/GPUI benchmark found, fixed

A benchmark of CEF 1.8.1 against the 1.8.1~gpui9 preview, in a container with 4 CPUs at 1600×900 and
120 %, on Xwayland over a headless Weston on the machine's Radeon (A) and on Xvfb with software rendering (B), ranked
six causes. Each was measured before and after with the same scripts, on the `medium` fixture (a 3,000-line diff with
300 changes, a 30,000-line lock file with 6,000), 200 wheel notches at 20 a second:

| | Before | After |
|---|---|---|
| Lock file scrolling, layout and paint a frame (A) | 28.2 ms | 3.6 ms (the 3,000-line diff's) |
| Lock file scrolling, CPU (A) | 58 % of a core | 10 % |
| Graph scrolling, frames for 200 notches (A) | 397 | 205 |
| Graph scrolling, CPU (A) | 28 % | 18 % |
| 3,000-line diff, frames from the click to quiet (A) | 42 | 4 |
| 3,000-line diff, CPU from the click to quiet (A / B) | 1.25 / 6.2-7.0 s | 1.07 / 1.5 s |
| Lock file, click to first draw (A / B) | 750 / 812 ms | 153 / 169 ms |
| Lock file, click to the whole diff (A) | 840 ms | 535 ms |
| Lock file scrolling, frames shown for 200 notches (B) | 143 | 199 |
| Graph scrolling, CPU (B) | 373 % | 253 % |
| Idle wakeups a second, the whole process | 4.0 | 0.0 |
| A CSV diff as a table scrolling, layout and paint a frame (A) | 7.3-8.0 ms | 5.9-6.5 ms (the table alone in File View: 5.0) |
| The same, CPU a frame (A) | 9.2-9.9 ms | 7.6-8.2 ms |
| A rendered Markdown diff scrolling, layout and paint a frame (A) | 3.5 ms (one run 5.9) | 2.9 ms |
| The same, CPU a frame (A) | 4.8 ms | 4.1-4.3 ms |
| A hex diff scrolling, layout and paint a frame (A) | 3.2-3.8 ms, 2.7-3.2 with three marks | not changed |
| Lock file edited in place, a character typed: the buffer / with the diff's rebuild (test) | 0.006 / 320.6 ms | 0.004 / 314.6 ms |
| The same, an undo (test) | 0.021 / 313.2 ms | under 0.001 / 311.0 ms |
| The same, 1,000 edits each an undo step: their time / the memory the history holds (test) | 346 ms / 794 MB | 4.1 ms / 4.8 MB |

- **The overview ruler** painted a quad per run of changed rows every frame, 12,000 on the lock file; its marks are
  cut into the strip's pieces once per layout and strip height, each drawn with its colour laid as many times over as
  marks lie there (`ruler_pieces`): the same pixels.
- **The graph's wheel** moved the rows under the pointer; `on_hover` found the new row as that frame painted, and its
  branch chip asked for a second frame. The wheel's handler now hovers the row from the list's new offset first.
- **A diff's colours** asked for a frame per 128-line piece, on screen or not; now only a piece among the lines drawn
  does (`drawn_lines`).
- **The lock file's alignment** (Myers, about 600 ms) held back its first draw. Lines are compared as numbers, the
  sides made meanwhile on another thread, and past 100 ms the text shows as it is until the diff comes, as Monaco's.
- **Software rendering:** every frame redraws the whole window, so the frames saved above are most of the gain; idle,
  it draws nothing. Nothing else was found asking for frames.
- **Idle:** `blocking` 1.7.0 keeps its pool's idle threads, each waking every 500 ms for good; 1.6.2 lets them go.
- **The table's and the rendered diff's rulers** drew a quad a mark every frame too (2,800 runs on a 20,000-row CSV, 950
  changes over 4,000 Markdown blocks), and the table worked its marks out again at every render. They're cut into pieces
  the same way now, once per table or layout, strip height and colours (`ruler_pieces`, the text diff's too). Their marks
  have three colours that lie over each other, so a piece is the colours over it laid in their order, as the GPU blends
  them: in sRGB, the window's surface isn't an sRGB one. Stacked quads were rounded to 8 bits after each and a piece is
  rounded once, so some of the ruler's pixels are 1 in 255 off in a channel; nothing else changes.
- **The editors' text is a rope** (`ropey`, MIT; `ui/input/buffer.rs`), the fields' and the diff's and merge tool's
  editors' alike. An undo step held a copy of the whole text: 1,000 of them in the lock file, 794 MB. Now a step shares
  all but the branch its edit copied, 4.8 MB for the same 1,000. An edit or undo in the buffer was already cheap and
  stays so; the keystroke's time is the diff's rebuild, below ("Typing into a big file"), and it's the same.
- **The hex view's ruler** was already cheap: closer changes share a mark, 400 at most, and hundreds of them cost no more
  than three, within the runs' spread.

Screenshots of both diffs settled (with the ruler) and of the graph after 7 and 23 notches are identical before and
after.

The last five rows were measured in the app (`GITVOLT_BENCH=1`: 16 px a frame for 8 s, and now the frames' layout and
paint, and a table's rows), in the same container on (A), three runs each by turns, on generated files: a 20,000-row CSV,
a Markdown file of 4,000 blocks, a 1.5 MB binary with a change every 40-70 rows (the hex view shows its first 256 KB), and
the lock file. The hex view and the lock file look the same to the pixel after; the table's and the rendered diff's
rulers are 1 in 255 off in some pixels, as above. The three rows marked (test) are `typing_into_a_lock_file` (`diff/edit.rs`,
ignored, run by hand in a release build), not the app: the fixture's kind of lock file, generated (30,000 lines, 6,000 of
them changed), the caret at line 15,000, medians of 30, on the dev machine; the memory is glibc's count of what's allocated,
the resident size agreeing within 1 MB. CEF 1.8.1 shows that CSV as its source ("Too many changes to line up by
row"), where this build shows the table. Its rendered diff's ruler had more of the removed and added colours and less
of the changed one than this build's, before this change as after: the order the marks are laid in, since matched
("Compared by eye with CEF").

The ported app against the 1.6.0 release, `tools/benchvs.sh`, by turns on one generated repository (4000 commits, 2000 loaded, a 3000-line file with two changes in the working copy), each in a nested KWin at 1600x900 on a virtual 60 Hz output, with the desktop in ordinary use (load 1-3). Three runs each after a warm-up that doesn't count. Timed from pictures, about 30 ms apart; memory and CPU from `/proc`, all the processes of a build. No frame times: a release of the CEF build has no port to ask.

| | CEF 1.6.0 (Xwayland) | GPUI (Xwayland) | GPUI (Wayland) |
|---|---|---|---|
| Start to graph rows, warm | 1003-1055 ms | 648-1138 ms | 373-665 ms |
| Open a 3000-line diff, first in the process | 549-593 ms | under the method's limit | under the method's limit |
| Idle CPU, graph | 0.40-0.45% | 0.20-0.25% | 0.05-0.10% |
| Idle CPU, diff open | 2.1-2.3% | 0.1-0.2% | 0.0-0.1% |
| CPU while the wheel turns, 20 notches a second | 71-73% of a core | 9.9-11.5% | no wheel there (below) |
| Memory after settling, PSS | 572-574 MB | 149-153 MB | 145-147 MB |
| The same, anonymous | 434-436 MB | 54 MB | 54 MB |
| The same, RSS summed | 1352-1357 MB, 10 processes | 236-240 MB, 1 process | 224-226 MB, 1 process |
| With the diff open, PSS | 688-697 MB | 159-162 MB | 152-154 MB |
| GPU memory | 60 MiB | 92 MiB | 92 MiB |
| Size | 369 MB installed | 122 MB binary, not stripped | same |

A diff's time runs from the click's input process returning, so it starts up to some 30 ms late: GPUI's readings were 4-7 ms, which says only that it's drawn within that; CEF's 549-593 ms is good to about the same. Start times spread more on this run than the first's (620-637 and 386-409 ms a day earlier), so the desktop's load shows in them. The wheel's row isn't one quantity: CEF animates each notch at the display's rate, GPUI moves at once, so GPUI draws about 20 frames a second there where CEF draws about 60. Per frame that's near what the table below found. The fake device has no notch on Wayland. CEF ran with its system title bar (an X11 session) and `system-ui` from no desktop session. Not measured on the real desktop at its 144 Hz, and not with a forge account; a first run after a boot will be slower for both.

The table below is the first slice's, kept for its frame times:

Same machine, repository and run for both: 24 threads, RTX 2080 SUPER, KDE on Wayland, about 144 Hz;
a generated repository of 4000 commits and 22 branches (`ui/e2e/perfRepo.ts`, since removed with the web UI's perf probes) with 2000 commits
loaded; a 1600×900 window at scale 1. Settle 5 s, idle 20 s, then 8 s of scrolling 16 px per frame.
Both are optimized builds without LTO. The CEF build has debug assertions on in `gitvolt-app` and
`gitvolt-core`, since that's what opens its DevTools port.

| | CEF (3 runs) | GPUI (4 runs) | Factor |
|---|---|---|---|
| Start to graph rows, warm | 1107–1312 ms | 375–409 ms | ~3× |
| Idle CPU, all processes | 0.3–0.4% | 0.05–0.10% | ~4× |
| Scroll CPU per frame, all processes | 10.84–10.98 ms | 4.10–4.47 ms | ~2.5× |
| Scroll frame time, median / p99 | 6.9–7.0 / 7.1 ms | 6.95 / 7.13–7.25 ms | same |
| Scroll frame time, worst | 7.1 ms | 9.26–13.88 ms | CEF better |
| Frames over 20 ms | 0% | 0% | same |
| Anonymous memory after settling | 415–416 MB | 44–45 MB | ~9× |
| RSS after settling | 1176–1183 MB, summed over 9 processes | 204–205 MB (PSS 180 MB) | see below |
| GPU memory | 78–84 MiB | 91 MiB | CEF better |
| Size | 369 MB installed (`libcef.so` 260 MB) | 64 MB binary | ~5× |

### Reading the numbers

- **The GPUI build does less.** The table above was measured when it had only the main view, before the
  diff and everything since. It still has no MR views or settings, whose code the web UI loads at startup. Its
  memory has grown and will grow as they arrive, so ~9× was an upper bound on the final gain, not a forecast; the table above has what it came to.
  The same goes for size: it links only the forge layer's Gravatar client so far.
- **The summed RSS overcounts CEF:** its processes share `libcef.so`, and a sandboxed renderer's
  PSS can't be read, so there's no exact PSS for it. Anonymous memory is the fairer figure.
- **Scrolling looks the same:** both hold the display's rate with no frame over 20 ms. The gain is
  CPU, so battery and heat, not smoothness. A weaker GPU may show more; this machine can't say.
- **CEF's DevTools connection** was open while it scrolled and adds some of its CPU. It runs under
  XWayland, GPUI natively.
- **Git operations** weren't measured: they run the same core and the git CLI in both.
- **The start times are warm ones.** A first launch took up to about 1.8 s, against 1312 ms for CEF's
  first run. The time goes to the platform coming up (49 ms warm, up to 1255 ms cold) and the window
  and its GPU context (about 250 ms warm, 500 ms cold), before any of GitVolt's own code draws.
- **Left out:** those first launches, two of which also showed 2.7–5.2% idle CPU with 69–126 frames
  (not explained: the first launch after a build, in the nested compositor, gave 0 frames and 0.15% in 20 s, the same as the second, so it doesn't reproduce away from the desktop; it must be looked at there before this ships, since an idle app costs nothing), and one run
  with the window in the background, where GPUI held it at 24 Hz by design. The measuring build
  turns that throttle off.

### Scrolling a code diff

Where a scroll frame of a long code diff goes, by `scroll_frame_bench` (`diff/view/scroll_tests.rs`, ignored, run by hand
in a release build): a fictional 20,000-line TypeScript file, every 37th line changed, coloured as a grammar would, in a
test window of 1600×900 at 125 % with Windows' own text system shaping, on the Windows PC. A frame is the scroll's update
and the whole window's drawing up to the GPU (nothing's rendered there), medians of 120 frames from row 5,000; a notch is
three lines a frame, smooth scrolling 17.7 px a frame (20 notches a second at 60 frames). Times a frame, before and after:

| View | Notch | Smooth | Quads a frame |
|---|---|---|---|
| Inline | 1.06 / 1.09 ms | 0.92 / 0.93 ms | 309 |
| Inline, whitespace, occurrences, sticky scroll | 1.34 / 1.35 ms | 1.20 / 1.21 ms | 885 |
| Split, the same | 1.86 / 1.88 ms | 1.70 / 1.72 ms | 1,594 |
| File View | 0.92 / 0.92 ms | 0.77 / 0.78 ms | 155 |
| File View, minimap | 1.47 / 0.98 ms | 1.34 / 0.84 ms | 1,728 / 155 |
| File View, minimap, the rest on | 1.77 / 1.30 ms | 1.64 / 1.12 ms | 2,304 / 731 |

- **The minimap painted a quad for each word of every line it showed,** 1,570 a frame on that file (0.49 ms, and as many
  quads for the GPU). Its text is now drawn into images of 128 rows and kept (`diff/view/bands.rs`); a frame places the
  two or three on screen (0.06 ms with the occasional new band amortised). A band is drawn as the quads were, each
  edge on the device pixel GPUI rounds that quad's to (half toward zero, from where the row falls that frame), so at
  125 % a band has two drawings, by whether its top lands on a pixel's edge or half way; a test compares them with
  the quads pixel for pixel at six scales and three places. The occurrence and selection marks over it are still quads.
- **Sticky scroll** walked up the rows from the top to its scopes' lines every frame, thousands on a long file; it finds
  them by halves now (`row_of`). It cost little here (0.05 → 0.045 ms): the walk was cheap per row.
- **What's left is GPUI's own:** of an Inline frame, a line's text is shaped only when it comes into view (GPUI's line
  cache keeps it from the frame before; a test counts it), 0.21 ms a notch for the five lines and numbers that come in,
  0.09 ms smooth; glyphs 0.10 ms (0.20 in Split), the line numbers 0.11 ms, whitespace dots 0.2 ms (a quad each). The
  rest of the window (the tab strip, toolbars, details, laid out and painted again every frame) is about 0.4 ms of it,
  measured by drawing the diff panel alone; `GitVolt::render` itself 0.07 ms. So the whole window's redraw doesn't
  dominate a diff's scroll frame; caching its other parts as views of their own would save at most that 0.4 ms, and
  would need the app's per-frame registries (anchors, the wheel's steppers) to survive a frame they aren't painted in.
- **Frames:** a notch with smooth scrolling off is one frame; on, its glide asks for one a frame for 120 ms (about 7 at
  60 Hz, 17 at 144 Hz), and none after (`app.rs`' wheel test). At 20 notches a second that's 20 frames, or the
  display's rate while smooth scrolling: 2–4 % of a core here with it off, 5–10 % with it on at 60 Hz, two and a half
  times that at 144 Hz, before the GPU's submission and the compositor. A slower or power-capped CPU scales those up.

### Rendered Markdown, PDFs, fonts

Same machine and build, under a script. The 5000-line Markdown file: first blocks in 51 ms, colours by 107 ms (the web's about 770 ms, roughly: its script sleeps were taken off), then 6–18 ms for the next files. Scrolling: 1150 frames, median 6.95, p99 6.99, worst 7.70 ms, no frame over 20 ms, 2.63 ms of CPU a frame. Idle on a file, a PDF or a font: 0.25–0.35% with a script's timer waiting and no frame drawn; the worker 0.00% and 16–17 MB. A window on a 300-page PDF at 180%, at page 70: 270 MB resident, holding the three pages near the view. Eight diagrams at the column's width: 404 MB.

### The diff, against Monaco

The same run on a file of about 5000 lines, with a change every few dozen lines: open it, open a
second file of that size, open the first again, then scroll about 18,000 px in 8 s. Monaco's side is
3 runs while the machine was quiet, GPUI's 4; each app's other runs had another program using a dozen
cores, and aren't counted. GPUI's numbers are its first piece of colour, which covers the first
screen here; Monaco's are when the screen's lines have their colours.

| | Monaco on CEF | GPUI |
|---|---|---|
| First open: text / colours | 592–685 / 627–718 ms | 8–24 / 18–29 ms |
| A second file: text / colours | 129–204 / 152–237 ms | 7–11 / 22–24 ms |
| The first again: text / colours | 104–127 / 106–129 ms | 9–15 / 10–15 ms |
| Scroll frame time, median | 6.9–7.0 ms | 6.94–6.95 ms |
| Scroll frame time, p99 | 7.0–13.9 ms | 7.29–13.95 ms |
| Scroll frame time, worst | 7.1–83.4 ms | 9.37–14.66 ms |
| Scroll CPU per frame, all processes | 4.5–5.1 ms | 2.48–2.91 ms |
| Anonymous memory, file open | 532–540 MB | 55–56 MB |
| Anonymous memory, after scrolling | 701–706 MB | 56 MB |

- **Opening is the clearest gain,** and it can be felt: a large file's first open goes from over half
  a second to a frame or two. Monaco's first open also loads its own code; that's a real cost of it,
  but it's paid once a session.
- **Colours run from the file's top down,** in pieces. A first change deep in a long file waits for
  the lines above it: about 0.4 s at the end of a 5000-line Rust file, while the text shows at once.
- **Monaco does far more** (moves, folding, its editing model), and this view will grow. The memory
  column is again an upper bound.
- **Not all CPU is alike:** Monaco scrolled by real wheel events, about 50 a second that it smooths,
  and GPUI by a set offset each frame, over about the same distance. Treat the factor as rough.
- **Idle:** a run with a file open shows 0.05–0.45% CPU and now and then a few frames, not always
  none. That's not investigated yet.
- **Since this round (themes, settings, profiles, tabs):** on the fixture, natively, warm: 0.15% idle CPU with 1 or 2 frames in 20 s, under XWayland 0.35 to 0.40% with 0 or 1 frames; the first launch after a build 2.7 to 3.6% with 40 to 82 frames, the one this page already leaves uninvestigated.
- **Since then:** with File History, the hex and image views and Open in added, two runs on the same
  kind of file show 7–24 / 12–33 ms to open, a 6.95 ms median and 9.37–9.46 ms worst frame, 2.27–2.36 ms
  of CPU per frame, 0.05–0.10% idle CPU with no frames, and 60–73 MB anonymous memory, up from 56.

To repeat the GPUI side, with `GITVOLT_T0` the launcher's clock in ms:

```bash
GITVOLT_T0=$(date +%s%3N) GITVOLT_BENCH=1 GITVOLT_OPEN=<repo> target/release/gitvolt-gpui
```

`GITVOLT_SHOW=<graph row>,<file>[,hunk|split|file|wrap|history|blame|swipe|onion|difference|fit|zoom4|menu|allfiles]...`
opens a file without an input device, for screenshots and for the diff's run above.

### Typing into a big file

A keystroke in File View made both sides' lines anew and compared them: on a generated file of 200,000
lines, 79–82 ms of a model's rebuild, where the line diff itself took 2–3 ms. Then only the changed
stretch's lines were made again (`DiffData::rebuild`, found by the texts' common start and end), and lines are compared
without copying them: 16 ms. In the app, real input, ten characters typed into that file: 0.85–0.88 s of CPU before,
0.33–0.35 s after (3 runs each); 3,000 lines: 0.13–0.15 s either way. Nothing's rebuilt off the window's thread.

The editor's text is a rope (`ropey`, lines broken at `\n` alone, as `split('\n')` breaks them): a line and its start
are the rope's index, no longer a list of starts made again at each keystroke; the text the last rebuild was made of is
kept as a clone of the rope, not a copy, and the rebuild reads both ropes' chunks in place, its lines borrowed from them
(a line across two chunks is copied). The whole text is made one string only where something takes one: a whole build,
a save, the colouring after a pause, the merge tool's view of its output (which makes its lines from it at each edit, as
before), a field's owner (`TextInput::text`, made once after a change and shared with its layout each frame).

That left a keystroke on the lock file with 6,000 changes at about 0.3 s, in the line diff and its marks: Myers over
the whole file, then every change marked again. Myers splits a file where its searches from both ends meet, so a line
typed anywhere can change how a far stretch lines up, and nothing short of running it again tells. A long file's lines
(past Monaco's 1,700) now line up by anchors instead (`diff/anchors.rs`): the lines found once on each side, in the same
order on both (patience's anchors, their longest run), each an equal line, and Myers between two of them, so a stretch
lines up by its own lines alone. A whole build and a keystroke's are the same function: the keystroke hashes only the
lines it changed, works the anchors out again (a pass over the hashes, then the run, a few milliseconds), keeps every
stretch whose two anchors stayed, compares again only the ones between, splices their ops in, and marks again only
those ops; the widest line is looked for again only when the widest went. A test makes random edits on random long
texts (typing, line breaks, deletes, a line pasted twice so an anchor stops being one, a block pasted) and checks each
keystroke's result against a whole build, ops, lines and marks (`a_long_files_keystroke_rebuild_is_a_whole_builds_whatever_is_typed`).
On the lock file the anchors mark as many lines changed as Myers over the whole did (12,000, in 12,001 ops), and a whole
line diff takes 16 ms instead of 642 ms. A typed character, `typing_into_a_lock_file` in a release build, medians of 30
(the caret at line 15,000): 3.50–3.84 ms with the rebuild, an undo 3.52–3.92 ms (4 runs). Before, 314.6 ms and
311.0 ms (the table above); the old rebuild run from the same binary by turns, the machine busier then, took 615–749 ms
and 484–509 ms.

The diff is now Monaco's, characters and all ("Differences from the web UI", the diff's lines), and comparing characters
costs more than lining lines up, so a long file keeps each change's runs of changed characters (`diff/kept.rs`). A
keystroke works the anchors out again as before, runs Monaco's line heuristics over the list of changes (a pass over
them, reading only the lines beside them), and compares characters again only from the last change before the edit
that stayed as it was to the first one after it; the marks of the changes outside that are kept. The same random-edit
test checks each keystroke against a whole build, and the anchors now take a line only when its neighbours are equal
lines too, so a lone unique line among lines moved about doesn't pin how they line up. `typing_into_a_lock_file`,
release, medians of 30: 3.77–3.97 ms with the rebuild, an undo 3.88–4.00 ms (3 runs). Typing inside one very large
changed block (a reformatted file) compares that block's characters again at each keystroke, as the web does at each
edit.

### A long file cut down to a few lines

A controller of about 2,000 lines of TypeScript split into files of its own, its commit leaving 18 lines (2,035 removed,
16 added): the diff showed its text uncoloured for about 3 s at a full core, then the whole file as one change. Two
causes. The one change of most of the file against the new lines was compared character by character by Myers, whose
steps grow with the square of the characters only one side has (about 60,000 here): it ran into `LINE_DIFF_LIMIT`, and
the diff gave up. And the colours waited for the diff: they started with the read's result, after the comparison, though
they need only the text. Now a change whose Myers would take more than about 0.1 s, a bound worked out from its length
and its characters before it starts (`MYERS_MAX_STEPS`), has its characters all changed past those both sides start with;
and the colours start with the text shown while the lines are compared (`build_showing`'s), and aren't made again when
the diff comes. Monaco takes 13 s on the same pair untimed (Node, the machine's capped CPU), past its 5 s limit, where it
keeps the lines lined up and gives the same one change without that start. `bench_a_long_file_cut_to_a_few_lines`, a
fictional controller of the same shape (2,028 lines, 79 KB, against 17), release, on the Windows PC:

| | Before | After |
|---|---|---|
| Both sides' lines | 0.36 ms | 0.36 ms |
| Line diff, all of it | 2,542 ms | 2.6 ms |
| of it, the big change's characters | 2,536 ms | 0.41 ms |
| Marks | 0.02 ms | 0.01 ms |
| Colours, the first 128 lines (the grammar loaded) | 23.6 ms, after the line diff | 23.3 ms, with the text |
| Colours, the rest of the old side | 133 ms | 136 ms |
| Rows and layout, each mode | under 0.1 ms | under 0.1 ms |

On the dev machine's capped CPU the comparison is about twice as slow, so it reached the 3 s limit; with the bound it
stays in milliseconds there too. `a_long_file_cut_to_a_few_lines_compares_in_a_moment` holds the line diff of that shape
under 1.5 s in a debug build and its two changes as they are, and `colours_made_before_the_diff_are_the_diffs` the early
colours to the diff's. Left: colours still run from the file's top, at about 70–90 µs a line of TypeScript, so a first
change deep in a long file waits for the lines above it (above, "The diff, against Monaco").
