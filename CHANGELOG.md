# Changelog

All notable changes to GitVolt (called GitBolt before 0.7.0) are listed here, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- **Delete branches in bulk** (#45), in both apps: Ctrl+click (Cmd on macOS) a branch or a folder in the sidebar's
  branch panels to select it, Shift+click or Shift+Up/Down for a range, Ctrl/Cmd+Space from the keyboard; Esc or a plain
  click clears it. A folder stands for every branch under it. Right-click the selection or a folder for "Delete N
  branches…", or press Delete; "Delete selected branches" is in Ctrl+P. A dialog lists every branch it will delete,
  locally and on each remote, and the ones it leaves out and why (checked out, in another worktree, a default branch);
  unmerged branches and the remote ones stay out unless their box is ticked, and the red button names what it does.
  Local deletes are one undo; a branch that fails doesn't stop the rest, and a toast says which failed and why.
- **Work over SSH and in Docker/Podman containers** (#41, experimental), in the desktop app: Open repository's Remote
  form (and "Open remote repository…" in Ctrl+P, the menu and the tab bar's) opens a repository on another machine
  through your system's `ssh` (a host from `~/.ssh/config` or `user@host:port`), or in a running Docker or Podman
  container, with a folder browser for its path. GitVolt downloads its agent for that machine's architecture once per
  agent version (the agent has its own release line, `agent/v0.1.0`, and the app pins one version, checked against the
  SHA-256s it carries), sends it to `/tmp/gitvolt-<uid>/` or `$XDG_RUNTIME_DIR`, as you choose, and
  keeps or removes it when you disconnect; a temp folder that can't run programs asks before using
  `~/.cache/gitvolt-agent/`. ssh's passphrase and password prompts come to GitVolt's credential prompt; a host whose key
  ssh doesn't know yet (a jump host's too) says to connect once in a terminal. A remote tab shows `host:path`,
  reconnects by itself when the connection drops, keeping its state (a reconnect that needs a password waits for
  Reconnect rather than asking unattended), and Close connection ends it; Recent connections reopens one. The app
  doesn't trust the machine's agent: what it sends is bounded (a hook's long error comes cut rather than ending the
  connection), its credential prompts show only for an operation you started there while it runs and say which
  machine asks, and the forge is asked about a remote repository's project only once you
  agree to it on that machine ("Use your GitLab account for group/project on build-01?"). A worktree or submodule
  opened from a remote tab opens on that machine. It's opt-in: until it's on, the Remote box says what it is and what
  it implies (a helper program from GitVolt's release, checked, run on that machine as you over your connection, no
  port opened; your files and git stay there, forge tokens here), with "Download and enable", which downloads both
  architectures' agents, with progress and Cancel, before turning it on; nothing is downloaded before, nor after an
  update while it's off. Settings › Remote repositories has the switch, the agents kept (version, size, folder) and
  Remove downloaded agents. It's marked Experimental (the Remote box's caption and first line, Settings, the command's
  tooltip) until the agent reaches 1.0. The web demo explains it the same way and says it's the desktop app's.
- **A light and a dark theme that follow the system,** in both apps: Settings › Theme's "Follow the system's light or
  dark mode" shows the light theme while the system is in light mode and the dark theme while it's in dark mode,
  switching as soon as the system does. Turning it on keeps the theme on screen, as the light or the dark one by its
  kind. While it's on, Light mode | Dark mode above the theme cards says which one they choose (and the editors below
  change), starting on the system's mode, and the cards mark each mode's theme; the palette's "Theme: …" sets the one
  for the mode the system is in.
- **Settings › Network,** per profile, in both apps (#40): GitVolt's own HTTPS (forge accounts, avatars, update
  checks) now trusts the system's certificates by default (the Windows certificate store, the macOS Keychain, the Linux
  CA bundle; off, Mozilla's bundled root store, its webpki-roots version, release month and size named on the page), so a forge behind an internal CA works; "Extra CA certificates" adds a PEM file's CAs either way, its
  errors shown on the page and in the requests'. The proxy comes from the environment (`HTTPS_PROXY`, `NO_PROXY`…, as
  before), is none, or is your own http, https or SOCKS proxy with a bypass list, its password kept in the keyring. The
  page shows git's own `http.proxy` and `http.sslCAInfo`, which push, pull and fetch keep using.

### Changed

- **macOS: one Keychain prompt per update at most, none after an in-app update** (#44). All your forge tokens, every
  profile's, are one Keychain item, read at launch, instead of an item per account read on its first use, which asked
  once per account after every update. An in-app update's old build then hands the tokens to the new one, which saves
  them as its own item, so it asks nothing; each side first checks the other's running code is GitVolt's (its signing
  certificate and bundle id). A `.dmg` installed by hand, or an update from a build that wasn't allowed with Always
  Allow, still asks once at launch; the first start of this version asks once per account as it copies them in. The
  per-account items are left in place, so a downgrade still finds them. Linux and Windows are unchanged.
- **Open repository's sections are boxes,** in both apps: Recent, Open, Clone, Remote and Your repos each sit in a
  card like the MR view's, captioned the same way, with each box's main button (Open directory…, Clone, Connect) at
  its bottom right. Under 1200 px wide, Recent sits over Your repos beside the rest, rather than three narrow columns.
  The desktop app's Remote form folds its agent's folder and keep option under "Agent options", which says what
  they're set to, and lists Recent connections under the form in the same box.
- **A tab started from the tab bar's empty space opens at the far right**, as a browser's new tab does: its menu's
  Open, Clone and Open remote repository, the double click and the Open button. Ctrl+O, the menu and Ctrl+P still open
  next to the active tab.
- **The desktop app asks the core's reads together, and a reload reads only what changed:** opening a tab no longer
  waits for its watch before reading, the graph and the sidebar are read at once, as are the WIP panel's four reads
  and a commit's details, message and files; a reload asks for the graph's changes since the version the tab holds
  (as the web UI does), and reads it whole when the core no longer has that version. On a 20,000-commit repository,
  time to the graph went from 221 to 192 ms here (410 to 300 ms with 50 ms added to each request, as a remote link
  would), a commit's files from 69 to 35 ms (210 to 83 ms), and a reload after a commit sends 2.9 KB instead of
  765 KB, in the same time.

### Fixed

- **A colour font draws its own digits and spaces in Settings' font previews** (the desktop app), as in the web UI:
  "Noto Color Emoji" took them from the fonts after it.
- **An editor, terminal or folder GitVolt opens comes to the front on Wayland** (the desktop app): the activation
  token for the click that opened it never reached it, so GNOME left it behind GitVolt's window with a "ready"
  notification. The web UI opens nothing itself.
- **The merge tool's panes scroll level, and its strips find the conflicts,** in both apps: Current, Incoming and the
  output now scroll by their lines' correspondence, as Monaco's merge editor does, so corresponding lines stay level
  whatever scrolls them (the wheel, a strip, the keys, Find), where lines one side added used to put them out of step.
  Each side's own changes besides the conflicts are tinted in its pane, as the diff tints an added line. The minimap is
  gone: a narrow strip like the diff's overview ruler marks each conflict in the side's colour and the side's changes in
  green, with the view over them; the text gets the width. A press on the strip jumps there and a held slider follows
  the pointer, where the minimap moved by a little; the strip and the sideways bar show the arrow, not the text's
  I-beam, and the hunk column and line buttons the hand.
- **Push after a second rebase forces with the right lease,** in both apps: a branch rebased in GitVolt, pushed from
  outside it (a terminal, an editor), then rebased again had Push force with the lease from before the first rebase,
  which the server refused as if someone else had pushed ("origin/x has commits x doesn't have"). A push from outside
  now ends the first rebase's lease, and the next rewrite leases what that push left.
- **The graph's Branch / Tag column no longer cuts off a chip at its edge,** in both apps: while a rebase runs, the
  detached HEAD's chip after the rebased branch's long name was squeezed and half hidden under the Graph column. Only
  the first chip now gives up room, ellipsizing its name but keeping its icons; the chips after it and the `+N` stay
  whole, and the connector starts after the rebasing chip instead of under it.

## [2.0.7] - 2026-12-14

### Added

- **History edits can leave stacked branches where they are,** in both apps, with Rebase's "Also move N stacked
  branches" checkbox: under Drop commit's armed row, under Squash's (which then arms first), beside Edit message's Save
  for an older commit, and in the interactive rebase's footer, where unticked the stacked chips show staying. It shows
  only when the edit would move a branch stacked below the tip, ticked unless `rebase.updateRefs` is false. Undo still
  puts everything back.

### Fixed

- **Editing a branch's history leaves another branch on the same commit where it is,** in both apps: Drop commit,
  Squash, Edit message, the interactive rebase and Rebase moved every branch at the edited branch's tip along with it.
  Such a branch is a sibling, not a stack: it keeps the old commits, whatever `rebase.updateRefs` says, and Rebase's
  "stacked branches" no longer lists it. Branches stacked below the tip still move along.
- **Edit message no longer says "Not in the loaded history" after saving** in the native app: it went to the rewritten
  commit before the graph holding it had loaded. That commit is now selected once it has.

## [2.0.6] - 2026-12-10

### Fixed

- **A link's hover and tooltip let go when the pointer leaves rendered Markdown** in the native app: from a link on an
  MR description's first line, moving up onto the panel's header kept the link underlined and its tooltip up.
- **The pointer's shape no longer sticks after it leaves text** in the native app: the I-beam over an MR's description or
  rendered Markdown, a diff's hand over hidden lines and arrow over its horizontal scrollbar, and the image viewer's open
  hand now end where the pointer leaves them, back to the arrow over the top bar and empty space.
- **Ctrl+F works in the merge conflict view,** in both apps, in each of its editors: Current, Incoming or the output,
  whichever has the keyboard, filled from its selection or the word at the caret. It searches that editor's text only,
  marks the matches, Enter steps through them, a click in another editor moves the search there, the output's count
  follows its edits, and Esc gives the keyboard back to the editor.
- **The merge conflict view's minimap and scrollbars keep up with the pointer** in the native app: a held slider (the
  minimap's, the overview ruler's, the sideways bar's) moves exactly as far as the pointer, on a long file too, as File
  View's does.
- **A collapsed branch's or folded merge's panel takes every click a graph row does,** in both apps: Ctrl+click adds a
  hidden commit to the selection or takes it out, Shift+click selects the range in graph order (hidden commits and graph
  rows alike), a right-click in a selection of several commits gives the selection's menu, a double-click acts as on a
  graph row, and a commit's node shows its author. The panel stays open and shows which of its commits are selected; a
  compare or multi-selection may mix hidden and shown commits.
- **Editing a commit's message saves again** in the native app: Save and Ctrl+Enter did nothing, for HEAD's message and
  an older commit's alike. A failure (a `commit-msg` hook's, say) shows as other failed writes do, and the edit stays
  open to retry.

## [2.0.5] - 2026-12-08

### Added

- **Open a folder in your editor, and visit a remote or branch in the browser,** in both apps (#38, #39). Beside each
  "Open in file manager" (the tab menu, a worktree's and a submodule's menu, the Repository menu) is "Open in editor":
  the editor that opens folders (VS Code, Cursor, VSCodium, JetBrains IDEs, Sublime Text, Zed, BBEdit, Nova,
  TextMate, or your custom command), or a submenu of them on your default; a file-list folder's Open in ▸ lists them
  above the file manager. The Repository menu also has "Open in GitLab" (the forge's name; "Open 'origin' in GitLab" for each
  remote when there are several), the branch picker "Open branch in GitLab" (its upstream's page) and "Open MR !12"
  when the branch has one, and a remote's menu "Open in GitLab" beside Copy URL. The palette has each: Open repository
  in file manager or in editor, Open repository on its forge…, Open branch on its forge. The menus' "Forge link" rows
  now name the forge too: "GitLab link", "GitHub link", "Forgejo link".

- **An MR/PR's activity links the issues, MRs and commits its events name,** in both apps: "mentioned in issue #1234",
  "mentioned in merge request !56", another project's `group/project#12` or `group/project!3`, and a commit's id, an
  "added 3 commits" list's included. An issue opens on the forge in the browser, an MR/PR of this project in its view
  (another project's in the browser), and a commit in the graph when it's loaded, else on the forge. They're links as
  a comment's are: a tooltip says where they go, Tab reaches them, Ctrl+click opens the browser, right-click has the
  link menu.

### Changed

- **Ctrl+F in a file fills the find box** as the web UI's editor does: with the selection when it's on one line,
  else with the word at the caret, and searches for it at once.
- **An MR/PR's branch card has a "Compare and review" button**, in both apps, where a small icon was: the bar under
  From and Into stays one flat strip of two halves, the counts and Show commits on the left, never narrower than
  they need, and Compare and review on the right, and its tooltip says it opens the changes in the diff view, where
  you add inline comments and send them as a review. When the bar can't hold its label beside the counts, it's the
  icon alone; Show commits is never cut, and takes Hide commits' room, so opening the list moves nothing.

### Fixed

- **The editor or file manager you open from GitVolt comes to the front** in the native app: Open in editor, a file's
  Open in ▸, Open in file manager and the default app. On Wayland (GNOME), GitVolt now hands the app the token the
  desktop gives for your click, without which it stayed behind GitVolt's window with an "is ready" notice; on
  Windows, it lets the app (or the running VS Code that `code` forwards to) take the foreground.
- **A submodule's "Open in file manager" opens its folder** in both apps, and a file-list folder's Show in Files in
  the native app: both asked the core for a folder that isn't a worktree, and it refused.
- **Show commits is there whenever the MR/PR has commits, even when the graph doesn't show the MR's branch,** in
  both apps. The list came from the graph alone, so a branch preset hiding the branch ("Mine" hides others'), a
  graph window short of the base or a long branch left the bar with plain counts and no commits. The repository
  lists them then, up to 1000 ("1000+ commits", the list saying only the newest are listed), and a commit the
  graph hides is revealed when you pick it.
- **People's pictures are smooth** in the native app: the graph's, the panels', the cards' and the remotes' were
  drawn from the forge's full-size picture, scaled down by the GPU without filtering, and looked jagged. Each is now
  resampled once to the pixels it's drawn at, and the graph's sits on whole pixels, centred in its ring.
- **Split's two panes each have a horizontal scrollbar** in the native app, as the web UI's: the right pane had none.
  Each sits along its own pane's bottom, sized by that side's widest line, and the panes scroll sideways together,
  by either bar, the wheel over either, the caret or find; a narrower side stops at its own end.
- **About's Check for updates opens no second About behind the first.** It opened another About over the one it
  was in, with a second dimmed backdrop; a dialog that's already open now takes its own place, on top.
- **⌘Q quits GitVolt on macOS,** from wherever the keyboard is, Settings included; it and File › Quit ask about
  unsaved edits first and save the settings, profile and tabs before the app goes.
- **A forge note that couldn't refresh clears with what failed, and says what it was**, in both apps. When only the
  branches' MR/PR badges failed, the MR/PR section said "Couldn't refresh: …. Last updated just now" (the list had
  refreshed); it now says "Couldn't refresh the branches' merge requests: …" until the badges answer. An open MR/PR
  view shows one note for one failure: its own refresh's when that failed, else the poll's, never the badges'. A
  forge's host name is resolved once and kept for its next requests (looked up again in the background each minute),
  so one slow DNS answer no longer fails a request, nor every request to that forge for a minute after; the lookup
  may take 10 s instead of 5 (glibc asks again only after 5 s).
- **Review mode's comment lines no longer wait for the forge**, in both apps. The lines a comment can go on are worked
  out from the repository's own diff of the MR/PR's merge base and head, made as GitLab and GitHub make theirs, so
  the forge's whole diff (GitLab's `/diffs`, GitHub's `/files`, every page) isn't read when those commits are here. It
  still is when they aren't (the note says to fetch when neither works), and for a GitLab file with over 200 KB of
  diff, which only that GitLab knows whether it keeps. Compare again on the MR under review waits only for its refs,
  no longer for its lines, so its diff shows at once. With the forge's diff 2 s away, the lines came in 2.0 s and now
  in under 10 ms; the file's diff itself never waited.
- **A clicked word's occurrences show beside every diff view** in the native app, as the web UI's: in Split at the right
  edge of the side clicked, as well as beside Inline's and Hunk's ruler and in File View's scrollbar. File View's
  minimap marks their lines across its width, and the caret's line in the selection's colour, as Monaco's does.
- **A rendered Markdown table's words stay whole** in the native app, as in the web UI: each column gets at least its
  widest word (a bold header's, or a code span with its padding) before the rest is shared out, so a header no longer
  breaks into "Require" over "d". A table too narrow for that scrolls sideways.
- **A press at the minimap's left edge scrolls the file** in the native app, as Monaco's does, and the text's selection
  stays. At a fractional display scale the map is drawn from the pixel its edge falls in, partly over the text, and a
  press there started a selection in the text instead, losing the one there was. The same goes for the overview ruler
  beside Inline, Hunk and Split, the strip at each side's right edge where a clicked word's occurrences show (it scrolls
  as the ruler does), and the ruler beside a rendered Markdown diff, where a press anywhere also started a selection.
- **Scrolling a file with the minimap takes about a third less CPU** in the native app. The minimap painted a mark for
  each word of every line it showed, some 1,600 a frame on a long file; its text is now drawn once, 128 lines at a
  time, and a scroll only moves those pictures. On a 20,000-line file at 125 %, a frame's work went from 1.34 to
  0.84 ms with smooth scrolling (1.47 to 0.98 ms a notch), and the GPU gets 155 shapes a frame instead of 1,728. Sticky
  scroll no longer walks up the file to find its scopes each frame.
- **A long rendered Markdown file or diff scrolls without laying itself out again** in the native app: what's on screen
  is laid out first, the rest a slice a frame, and it's kept (up to about 600,000 characters), so a scroll back, a page
  at a time or by the scrollbar's thumb lays nothing out. A code block whose colours bring bold or italic lays out
  that block again, not the whole view.

## [2.0.4] - 2026-12-08

### Added

- **Ubuntu Sans comes with GitVolt as the UI font's fallback.** Where the system's UI font isn't installed, the UI
  draws in Ubuntu Sans instead of whatever font was left; the native app on Linux no longer logs "failed to load font"
  for it. It's also a choice in Settings › Appearance › Fonts, marked "bundled". The system's UI font stays the default.
- **The native app's code font covers Cyrillic, Greek, Latin Extended and Vietnamese,** as the web UI's: it bundles
  JetBrains Mono's full release instead of its Latin letters only, at the same size and spacing.

### Fixed

- **A long file cut down to a few lines opens coloured at once** in the native app's diff. Its text showed uncoloured
  for about 3 s while a core compared its characters one by one, then gave up and drew the whole file as one change.
  The colours no longer wait for the comparison, and a change that is mostly one side's text is no longer compared
  character by character: its lines show what was removed and what was added, in a few milliseconds.

## [2.0.3] - 2026-12-07

### Added

- **The word under the caret and its other occurrences are highlighted** in the native app's diffs, File View and
  editor, as the web UI's editor does: whole words, case-sensitive, with marks in the minimap and the scrollbar beside
  the text. Selected text on one line highlights its other occurrences too.

### Changed

- **A selected row in the sidebar and the Stack stands out from a hovered one.** It took a little more than half
  the selection's tint, about as strong as a hover; it now takes the whole tint, twice a hover's.
- **Find in a split diff searches one side at a time,** as the web UI's: the new side, or the old one once you click
  into it. Its count, its matches and Enter's steps are that side's, and the box sits over it.
- **A merge request's Stack is a section like the view's others.** Framed as its Branches card, it lists the stack
  from its bottom as the sidebar lists merge requests: each with its state's icon (the state in its tooltip), its
  number and title, and its pipeline when it needs a look and its auto-merge, as its sidebar row shows them, a line
  joining the icons. This one is the selected row; any other row opens its merge request, from a click or from the
  keyboard. The retarget-and-rebase step after a merge sits in its footer.

### Fixed

- **A menu or a tooltip opened over a floating panel shows on top of it.** A right-click on a collapsed branch's
  hidden commits (and a menu or tooltip from a review zone or a thread) drew behind the panel it came from.
- **A Markdown table keeps all its borders at any scroll position.** At a display scale like 120 % a line could fall
  between two device pixels and fade out; each now sits on a whole device pixel, one device pixel thick.
- **A stash in the graph shows its icon** (the paper tray, as the toolbar's and the sidebar's) inside its dotted
  square, as in 1.x; the native app drew the square empty.
- **Review comments on a large file's lines.** A file whose diff GitHub or GitLab doesn't send with the others (one
  GitHub loads only on Load diff, one GitLab collapses) said it took no line comments, though both forges take them.
  Its lines now take comments as any other file's, worked out from the repository's own diff of the merge request's
  commits. Only a file the forge has no diff for at all (GitLab's Too large, past GitHub's 20,000 lines) or a binary
  one keeps the note.
- **Ctrl+C (Cmd+C on macOS) copies text selected in rendered Markdown.** In the native app, a selection in a merge
  request's description, a comment or What's new wasn't copied: only the right-click menu's Copy worked. Ctrl+A
  (Cmd+A) there now selects all of its text, and on Linux a selection there is the primary selection, pasted with a
  middle click, as the file preview's already was.
- **The merge request panel narrows again.** In the native app its edge could widen it but not narrow it; it now
  goes down to its least width, and lights up under the pointer like the other edges.
- **Resizing is smooth, with no tooltips on the way.** While an edge or a sidebar section's divider is dragged, the
  rows and buttons the pointer crosses no longer show their tooltips, cards or hover, and the native app's sidebar
  dividers no longer stutter on the way.
- **Every resize edge lights up in the same blue.** The sidebar's section dividers were dimmer than the others; the
  sidebar's own edge now lights up too, and every edge stays lit while it's dragged.

## [2.0.2] - 2026-12-05

### Fixed

- **Update no longer quits GitVolt.** In 2.0.0 and 2.0.1 the native app quit as soon as the update dialog opened
  (from the update button or Check for updates), so those versions can't update themselves: download this one from
  the release page and install it over them.

## [2.0.1] - 2026-12-05

### Fixed

- **Show whitespace In a selection shows the selected spaces and tabs.** The selection was drawn over their dots
  and arrows, hiding them; it hid them in Everywhere and the other modes too.
- **A tab is one character to the caret.** A press, a drag or the arrow keys no longer land inside a tab's width,
  selecting part of it: a press in one goes to its nearer edge, as in 1.x. With Show whitespace, its arrow spans the
  tab instead of one space.
- **Smooth scrolling with a high-resolution wheel** (a free-spinning one, such as Logitech's MX Master) no longer
  jitters: its fine steps scroll as they come, and a stepped wheel spun fast glides on at an even speed.
- **A video or an image no longer has a thin coloured line along its edges** when it's shown larger than it is
  (zoomed, or at a display scale above 100 %): the native app drew a sliver of another picture there. Images in the
  image diff, the image viewer, Markdown, PDFs and SVGs keep their edges too.
- **The wheel over a dialog scrolls the dialog.** With What's new (or any dialog, the lightbox or a menu) open over
  a diff, the wheel scrolled the diff behind it. What's new's notes have their scrollbar now and fit a short window,
  and their last lines are no longer cut off: Markdown outside a pane (notes, comments) was measured in another font
  than it was drawn in.
- **A collapsed branch's hidden commits behave as the graph's rows.** In the panel that shows them, a row has the
  pointer cursor, its author shows their email on hover and its date the other form (as the Date column shows
  author or commit time), its message shows in full on a rest of the pointer, and a click on its SHA copies the hash.
  A right-click opens its commit's menu, as in the graph, and so do the menu key and Shift+F10 on the selected one.
- **A right-clicked commit keeps its outline when the graph reloads.** With its menu open, a new commit above it (a
  cherry-pick, say) left the outline where the row had been, on another commit; it now moves down with it.

## [2.0.0] - 2026-12-04

GitVolt 2.0 is a native app. Its UI is drawn with GPUI, the UI framework of the Zed editor, instead of in Chromium:
the same views, keys and settings as 1.8, without a browser underneath.

### The native app

- **No Chromium.** The Chromium-based app is gone, and so is `chrome-sandbox`. The packages are a fraction of the
  size: the .deb is 44 MB instead of 170 MB, the Windows installer 36 MB instead of 193 MB.
- **Quicker and lighter.** Measured against 1.8.1 on the same machine: it starts in a quarter to a third of the
  time (a sixth with 20 tabs restored), a 3,000-line diff is fully drawn about 12 times sooner and a
  30,000-line one 2 to 3 times sooner, scrolling uses about a fifth of the CPU, a saved file shows in the file list
  in a quarter of a second instead of 0.6, it uses a quarter to a third of the memory, and an idle window uses no
  CPU, also with 20 tabs open. The figures are in the table at the end of this section.
- **1.x upgrades in place.** The packages keep their names, so installing 2.0 replaces 1.x and keeps its settings,
  profiles and accounts. On its first start 2.0 also copies, once, 1.x's unsent drafts (commit messages, new
  merge requests / pull requests) and the view preferences the two share (zoom, density, the diff's and file
  list's choices, the splits, the Open screen's and branch picker's order) from 1.x's Chromium profile, which it
  only reads. On macOS the keychain asks for your password once after the upgrade before it hands over the forge
  tokens (Always Allow).
- **Videos play in the diff, H.264 and HEVC included**, through libmpv from your system (`libmpv2` on Debian and
  Ubuntu, `mpv-libs` on Fedora, `mpv` on Arch and Homebrew); videos uploaded to merge requests and pull requests
  play in place too. Without libmpv GitVolt says how to install it, and the system's player still opens them.
- **Windows 11's own window buttons, with Snap Layouts** on the maximise button.
- **A CSV or TSV with thousands of changes stays a table,** where 1.x fell back to its source.
- **Graphics:** Vulkan on Linux, Direct3D 11 on Windows, Metal on macOS.

Measured on 2026-12-04, Linux, 4 CPUs, a 1600×900 window at 120 %, both apps in the same container on the same
fictional repositories; the median of 3 runs. Memory is the proportional set size of all of the app's processes.

| | 1.8.1 | 2.0 |
|---|---|---|
| Start to the graph, a medium repository | 0.79 s | 0.21 s |
| Start to the graph, 50,000 commits | 0.82 s | 0.25 s |
| Start with 20 restored tabs, the shown repository with 8 worktrees | 1.86 s | 0.33 s |
| Switch tabs | 36 ms | 10 ms |
| A 3,000-line diff, fully drawn | 1.75 s | 0.15 s |
| A 30,000-line diff: text shown, fully drawn | 2.2 s, 2.3 s | 0.14 s, 0.95 s |
| A saved file shown in the file list (8 worktrees) | 0.58 s | 0.25 s |
| Scrolling the graph, CPU | 62 % of a core | 11 % |
| Scrolling a 30,000-line diff, CPU | 37 % of a core | 7 % |
| Memory: the graph, a 30,000-line diff, 20 tabs | 486, 688, 499 MB | 125, 160, 163 MB |
| Idle CPU, 20 tabs open | 0.1 % | 0 % |
| Idle CPU, a text field's caret blinking | 0.7 % | 0.03 % |

### Added

- **Smooth scrolling** (Settings › Appearance): a mouse wheel's notch glides into place instead of jumping there, in
  every list and view. Off by default; a touchpad scrolls the same either way.
- **The graph's Date column can show the author time** instead of the commit time: Settings › Graph › Date
  column shows, or the graph header's right-click menu. The header follows (Author date / time).
- **View all files shows where the changes are.** Beside the list, in place of its scrollbar, a mark for each
  changed file in its status colour (a collapsed folder gets one), and the view's place; click it to go there.
- **Open merge request / pull request rows have a Copy link button.** In a merge request's menu, a branch's or
  commit's `Open MR !12`, and a commit message's `Open !12`; the row itself still opens it.
- **After a crash, the next start says so,** with what went wrong, Open logs folder and Copy details, so the log
  can be shared; before, the window just closed.
- **Hovering an author in the graph shows their email,** `Name <email>`, in the Author column as on a commit's
  avatar and in the details panel.
- **Show whitespace has two more modes:** In a selection marks spaces and tabs only in the selected text, and
  Trailing only those after a line's last character (all of a blank line's). Settings › Diffs and editors.
- **Videos zoom as images do.** A video's diff or file has the image diff's Fit, Zoom slider and editable %, and
  Ctrl+wheel; both sides zoom together, and a video zoomed past its pane pans by dragging, its controls staying
  in view. It opens fitted, as before. In the web UI, the viewer a comment's video opens in zooms and pans too,
  as for an image.

### Changed

- **Fewer git processes per read (performance).** Selecting a WIP row runs two instead of four in a repository the
  file watcher can't cover (past its folder limit): the staged list's diff is skipped while nothing is staged, the
  commit identity is read again only after a git config change, and untracked files' line counts are kept while
  the files are unchanged. Compare with working tree runs one instead of three, a long list of changed files is
  diffed in one run instead of up to eight (Linux and macOS), and a commit's signature is checked once when two
  views ask at the same time.
- **Big repositories with many worktrees refresh without re-running `git status` everywhere.** The file watcher
  now sizes itself from the system's limit (on Linux, half of `fs.inotify.max_user_watches`, shared by every open
  repository) instead of stopping at 20,000 folders, and a worktree whose folders don't all fit re-reads only its
  own status. Before, past 20,000 folders every refresh re-ran `git status` in every worktree, and changes in the
  folders past the limit went unseen. On a repository of 8 worktrees and 24,000 folders, a refresh after a save
  takes 3 ms instead of 50 to 120 ms and runs no `git status` instead of 8. A save or a terminal checkout also
  re-reads only the index that changed, and the watcher reads refs, `packed-refs` and indexes only when they did.
- **A repository with many worktrees shows its graph without waiting for all of them.** Opening it, the file
  watcher reads the worktree the tab shows first, and watches and reads the others after, in the background; their
  WIP rows fill in as each one is read. On a repository of 8 worktrees and 24,000 folders, the graph shows in
  60 to 120 ms instead of 290 to 320, and every worktree is read by 350 to 420 ms.
- **Big repositories draw faster.** A frame of the window does a quarter of the work it did on a repository with
  thousands of branches and changed files: what the sidebar's folders, the graph's branch labels, the file list's
  folders, the review's badges and the commit details derive is worked out when it changes, not at each frame. A
  large file scrolled far down no longer slows each frame (sticky scroll looked through every line above), a
  field's blinking caret redraws only itself, and a long operation's output redraws the window at most ten times a
  second.
- **Starting with many tabs open is quicker, and so is a change in a repository several tabs show.** The shown tab
  opens first and its graph doesn't wait for the others, which open behind it a few at a time and read their
  graph, branches and changes once you switch to them. A change in a repository reads again only the tab on screen;
  its other tabs read when shown, and the WIP panel's lists only for the worktree that changed.
- **Stage this line takes both halves of a changed line.** On a one-line edit, the gutter's + and the menu's Stage,
  Unstage or Discard this line now take the removed line and the added one together, rather than one half, which
  left the old line in place as well. An uneven change's extra lines still go alone; a selection takes what it covers.
- **A PDF or Mermaid diagram is read in a worker as confined as a video's** (on Linux: ended with the app, no new
  privileges, Landlock), and an answer larger than a page or a diagram can be ends it.
- **The packages include the spell-check dictionary's license** (SCOWL's, and Chromium's for its words), and their
  license metadata names it.
- **A packaged build ignores the test hooks' environment variables** (`GITVOLT_SCRIPT`, `GITVOLT_TEST_FORGE`,
  `GITVOLT_DEBUG_PIPE` and the rest); development builds still read them.
- **The Keyboard Shortcuts panel lists every shortcut from the start,** not only after you have opened the Markdown editor, a merge request or a review.
- **Tags list newest first,** the latest release on top. The sort button still switches to the folder tree.
- **Sticky scroll pins the declaration, not a lone `{`,** and it's on by default. With the brace on the next line
  (PHP's PSR-12, C#, Allman-style C), a block is pinned and folded from the line that declares it, over any
  continuation lines such as `implements …`. Settings saved by an earlier version keep their choice.
- **Stepping through tabs no longer fetches each one.** A tab's background fetch waits until it has been shown for
  two seconds, at most two run at once across tabs, and a merge request / pull request poll stops as soon as its
  tab is left. A remote whose fetches keep failing is asked less and less often (up to every 15 minutes) until one
  works.
- **Fewer forge requests and lighter caches.** A branch with no merge request / pull request is looked up again
  after an hour, then two, four, up to a day, rather than every hour; its lookup is immediate once it moves. The
  merge request cache is read without re-encoding it, saved once per change off the request threads, and the
  avatar index is written once per batch of pictures.

### Fixed

- **An untracked symlink to a folder no longer fails to open in the file list.** Its line staging said "Could
  not access '<folder>/null'"; it now says to stage the symlink whole, as for a tracked one.
- **On Windows, cancelling a rebase, cherry-pick, merge, pull or other write no longer leaves the repository
  locked or half done.** git was stopped mid-step and left its `.lock` files behind, so the rebase couldn't be
  aborted or the next action failed on "another git process seems to be running"; and on every system a Cancel
  could land mid-checkout and leave files that blocked the abort, or, now and then, leave a `.lock` git was creating
  at that instant (a cherry-pick then stayed in progress). A Cancel now waits for git's current step to end,
  removes the locks the stopped git left, and puts the repository back as it was; one that comes once the work is
  done says so instead of reporting Cancelled.
- **The web demo: a graph date's tooltip goes when Enter opens a diff over it.** In Safari and other WebKit
  browsers it stayed until the pointer moved, and the first Esc only dismissed it instead of closing the diff.
- **A commit's description uses the message box's whole width;** only its summary keeps clear of the edit pencil.
- **Undo and Redo work again after the interactive rebase's Reload drops the commit whose message was open.** They
  stayed disabled, "Finish editing the message first", with no message to finish.
- **Create worktree from a branch on several remotes tracks origin,** as Check out does, not whichever remote
  is listed first.
- **A diff's Save looks unavailable while there's nothing to save,** instead of a live button that does nothing.
- **The interactive rebase's chip × and "Add a branch here" are reachable by Tab.** They were hidden until the
  row was hovered, which also kept the keyboard off them; Shift+F10 on a chip's × opens the chip's menu.
- **Ignored files that keep growing no longer make GitVolt re-read status (performance).** A log that a
  container or a dev server appends to, inside a tracked folder but gitignored, re-ran `git status` every
  few seconds; it's now asked about once and its writes are left alone.
- **An index refresh no longer wakes the file watcher.** `git status` rewriting the index (in a terminal, or GitVolt's own reads) woke it for an empty pass each time.
- **A merge request whose branch merged its target in lists its commits.** Its header now counts
  and shows what the branch has and its target hasn't (git's `base..tip`), as the forge does.
- **The line beside a diff's overview ruler** stands against the ruler, not 10 px to its left.
- **A submodule opens in a tab of its own.** It showed only "… is not a worktree of this
  repository": GitVolt took the submodule's git dir (`.git/modules/…`) for its checkout.
- **Drop commit works on the branch's latest commit.** It was refused with "Every commit is
  dropped"; the branch now moves back to the commit before it, and Undo brings it back. In the
  interactive rebase, dropping every commit no longer blocks Start, which says where the branch ends.
- **A force push asks once.** When someone pushed since your last fetch, Push used to ask to force,
  fail on its lease, then ask again; it now says the remote has commits you haven't fetched and offers
  Fetch or Pull. A server that refuses force pushes says so instead of asking again. Redoing a rebase or
  an amend, or a rebasing pull onto another remote's branch, now force-pushes with lease without asking,
  as the rebase did. The rejected push's choice is "Force push", not "Force push…".
- **A click or a second right-click where a context menu opened closes it.** Menus open a pixel past the pointer, as
  the desktop's do, so a click there no longer lands on the menu's edge, and a right-click there no longer opens the
  menu again. A right-click elsewhere still opens it there.
- **The toolbar in a narrow window.** The repository and branch names stay on one line, cut with an ellipsis, the
  repository's first, and Actions, Search and the changes button no longer slide over Stash and Pop.
- **The reaction picker's smiley closes it.** A second click on Add reaction closed the picker and opened it again.
- **Delete file in a conflict that isn't text arms first,** as every destructive button does: the first click says
  "Click again to delete the file", the second deletes it, and Esc or a click elsewhere cancels.
- **Overwrite, after a save finds the file changed on disk, says what failed when the file can't be read,**
  instead of saying it was deleted.

## [1.8.1] - 2026-12-01

### Fixed

- **macOS: commits made outside GitVolt show up in big repositories.** The file watcher fell
  minutes behind while files kept changing, and could miss a commit until the next fetch. Coming
  back to the window now also checks for anything it missed (#34).

## [1.8.0] - 2026-11-30

### Added

- **Stash just some files.** Right-click a file or folder in Staged or Unstaged (or press
  Ctrl+Alt+Shift+S on the open file) to stash only its changes in that list; Pop puts them back
  there, and the rest stays as it is. "Add … to <latest stash>" builds one stash up from such bits.
- **Merge with a merge commit when a fast-forward would do.** A branch menu or drop onto a branch
  that's only behind now offers Merge beside Fast-forward, keeping both parents (#35).

### Fixed

- **Pop and Apply keep other staged files staged.** git's own unstaged them, then refused.
- **A PR's view reads its reviews once.** Its detail and its conversation asked at the same time, so GitHub heard it twice.
- **A commit made with the git CLI no longer stays listed as staged.** The WIP row kept showing
  what was just committed (also after `git reset --soft`) until something else refreshed it (#33).
- **One tooltip at a time.** A graph chip's tooltip no longer covers the chips stacked under it, and gives way at once to the next one's.

## [1.7.0] - 2026-11-20

### Changed

- **An idle GitVolt barely wakes the CPU (performance).** Chromium's message loop backs off to
  once a second when nothing happens (33 wakeups a second → 6, CPU 0.8% → 0.2%), and on Linux,
  reading files in a repository no longer wakes the file watcher.
- **Graph refreshes send only what changed (performance).** After a commit, 6 KB instead of
  825 KB on a 2,000-commit window. A HEAD move reads only the new commits, unchanged rows aren't
  redrawn, and laying the graph out takes a third of the time.
- **A rebase shows each commit in the graph as it lands.**
- **Fewer `git status` runs (performance).**
  - Reads refresh the index as `git status` does in a terminal. Saves stay fast after a clone or
    anything that touches every file: on a 20,000-file repository, 26 ms instead of 220 ms.
  - Opening a repository or switching to its tab runs status once instead of three times.
  - Push and new branches or tags run none, staging runs one and a commit two.
- **Merges, rebases and checkouts do less work after they run (performance).** One reload instead
  of two or three, and conflict prediction with `git merge-tree`, about four times faster.
- **Large diffs open sooner (performance).**
  - Diffs with thousands of changed lines use Monaco's faster legacy algorithm (a 30,000-line
    lock file: 5 s → 1.5 s), and the last four diffs open again at once.
  - A diff you've moved on from stops computing.
  - Large removals in Inline and Hunk draw only the lines near the screen (a deleted 20,000-line
    file: 1.4 s → 0.2 s).
  - The first diff of a session opens as fast as the next ones.
  - Markdown and CSV previews build the source diff only when you switch to Source.
- **Images, PDFs and media load as raw bytes (performance).** A 5 MB PNG shows in 0.15 s instead
  of 0.7 s, and these files now ask before loading only from 16 MB (text files stay at 2 MB).
- **Opening a file no longer prefetches a heavy neighbour (performance).** Images, PDFs, media,
  binaries and changes over 2,000 lines load when you step to them.
- **File History and Blame keep up with long histories (performance).**
  - File History draws only the rows on screen: ↑/↓ with 2,000 rows takes 17 ms instead of 73 ms.
  - "Load more" continues one git walk instead of starting over.
  - Blame reads `--incremental` (11 KB of git output instead of 4.5 MB for a 50,000-line file),
    and its gutter no longer redraws on every scroll.
- **Pickers and filters keep up with big repositories (performance).** The branch, Pin and Set
  upstream pickers are built when opened and draw only the rows in view. The sidebar and file
  filters show each key at once.
- **Less re-rendering (performance).**
  - Dragging the sidebar's edge saves its width once, on release. The edge also takes ←/→ and
    Home/End.
  - The tab bar renders only when its tabs change.
  - Arriving avatars redraw the graph once per frame.
- **Fewer forge requests (performance).**
  - A quiet minute with an MR/PR open: GitHub 9 → 7 requests, GitLab 6 → 4, all 304s.
  - Hover cards make 2 requests instead of 3–5.
  - Lists up to 8 MB are revalidated rather than downloaded again.
  - PRs without checks back off up to 30 minutes.
- **The background fetch connects to each remote once (performance).** Remote tags are listed
  again only when 15 minutes old, or on your own fetch or pull.
- **Fetch progress reaches the window at most ten times a second.** An operation's start and end
  are never dropped.
- **Repositories open sooner after launch.** The login shell starts first, and the first
  background fetch waits for the graph.
- **Less memory and disk.**
  - One Chromium process less (76 MB).
  - Stale Chromium profiles, components and logs are deleted at start (about 150 MB on an
    upgraded install).
  - Closed diffs and closed tabs free what they held.
  - The forge caches stay bounded.
- **The sidebar lists main and develop first.** In tree sort, each level starts with the
  production branch, then the development branch.

### Fixed

- **Closing a tab gives back its repository's memory.** The last tab showing a repository lets go
  of it, and of its file watcher.
- **Less memory with many tabs.** A hidden tab gives back its graph canvas (with 50 tabs,
  333 MB → 161 MB) (#29). After 30 seconds hidden, it also gives back its image Difference canvas
  and its open PDF, so flipping between tabs keeps them as they were (#32).
- **Push no longer asks where to push a branch the remote already has by its name.** It pushes
  there and tracks it, and once the branch is rebased, it force-pushes with lease.
- **Typing right after Ctrl+S in a diff no longer loses keys.**
- **Clicking a deleted line copies it** when the whole file was deleted, or the removal starts at
  the top of the file.

## [1.6.3] - 2026-11-17

### Fixed

- **A second click on a menu row no longer runs it again instead of confirming.** While a row's
  action is still finding out whether to ask (a merge or rebase checking for conflicts, slower
  while a long fetch runs), the row shows a spinner and ignores further clicks; it arms or runs
  once the answer comes. Before, nothing showed, and a second click started the action over and
  armed it again, so the confirm seemed to ignore clicks until the fetch was done. An armed
  row also stays armed when the menu fills in the editors or remotes it loads on every opening; a
  late answer used to disarm it, and the click meant to confirm armed it again.
- **A fetch your merge, rebase or other change cancelled runs again as soon as the change is done.**
  A change you start still stops a background fetch at once; the fetch used to wait for its next
  scheduled time (a minute or more). A fetch you started yourself isn't stopped: the change waits
  its turn, and the status bar's queue says so (`Fetch repo · Rebase waiting`).
- **A running pipeline's spinner no longer keeps the app busy in the background.** Spinners turn
  without waking the page's main thread: each turn used to make Chromium redraw the page about
  five times a second, for as long as a merge request's pipeline ran. A pipeline's or a forge
  merge's spinner also stops while GitVolt's window is in the background, where the merge request
  isn't refreshed anyway, and turns again when you come back. The busy-page log now names an
  animation still running a minute after the window lost the focus.

## [1.6.2] - 2026-11-15

### Added

- **What's new after an update.** The first start of a new version puts "Updated to GitVolt
  <version> — see what's new" in the notification bell; it opens the notes of every version since
  the one you ran last, newest first. Help › What's new shows them again. The notes come with the
  app (its changelog, built in), so nothing is fetched.

### Changed

- **The status bar's queue names what is waiting.** `Fetch repo · Rebase waiting`, or `Fetch repo ·
  Rebase and 2 more waiting`, instead of `Running: fetch repo · 1 queued`; the tooltip lists them all.
- **Updates take one click.** The update dialog's **Install and restart** downloads the package,
  checks it against the release's SHA256SUMS, installs it and restarts GitVolt, with no further
  click. Unsaved edits ask before the download starts, not at the end (edits made during it ask
  again before the restart; kept, the update waits on **Restart GitVolt**); a step that fails or is
  cancelled stops there and says why, and GitVolt never restarts after one. It carries on with
  the dialog closed (the status bar's pill shows its progress). On Windows the installer takes
  over as before (the `.msi`'s button is **Install**: start GitVolt again after it). The status
  bar's **Update to X** opens the dialog, with the notes of every version since yours, instead
  of starting a download; and Check for updates in About opens it as soon as it finds an update,
  in place of the **Show update** button.

### Fixed

- **Memory no longer grows with every call to the core.** Each request from the UI left its
  headers behind in the app process, about 1.5 KB a request, for as long as GitVolt ran (20,000
  requests: +31 MB). The `cef` crate's `CefStringMultimap` frees neither the map nor the strings
  read from it; the runtime now reads a request's headers through CEF's C API.
- **The window no longer gets stuck full screen on GNOME (Linux).** After a change of monitors,
  GitVolt could reopen or put itself back at exactly a monitor's size, on a monitor with no panel
  or dock; GNOME then took the window for an old app going full screen and put it over the panels
  and docks, where double-clicking or dragging the title bar did nothing, until GitVolt was
  closed. GitVolt now tells GNOME it draws its own frame, never sizes itself to a whole monitor
  (it takes 90 % of it, centred), and doesn't save a full screen window's size as its normal one.
  A double click on the title bar, the maximize button, or a drag from the title bar of a window
  that is full screen anyway takes it out of full screen.

## [1.6.1] - 2026-11-12

### Added

- **Emoji completion everywhere.** A `:` opens it in the commit summary and description too, not only
  in Markdown fields: the gitmojis matching what you type come first, with their meaning, then the
  other emojis. A pick inserts the emoji in a commit message and the `:shortcode:` in Markdown; a
  `:code:` typed in full stays as typed. The popup stays on screen and Cmd+Z takes a pick back
  (#24).
- **Busy-page diagnostics.** When the window keeps its main thread busy with nothing running (an
  animation-frame loop that never stops, long frames back to back, an endless CSS animation that
  restyles every frame) for 10 seconds, GitVolt writes one warning to its log file: what ran and
  from which code location, the window's focus and visibility, and the running animations; and a
  second line when it ends. Only code locations and class names, no repository content, and it
  stays in the local log file. It costs nothing while the app is idle.

### Changed

- **Interactive rebase: an action key moves on.** Pick, Squash, Fixup, Drop and Edit select the next
  commit down after setting the action (after the last selected one, when several are selected),
  so `D D` drops two in a row without the arrow keys. The last row stays selected.

### Fixed

- **A clean push no longer warns.** A server hook that echoed git's own output (`HEAD is now at
  <sha> error-log-charts: ...`, ref-update lines, diffstats) made the toast say there was a
  problem. Those echoes are plain info now, and a failure word counts only as a whole word, not
  inside a name like `error-log-charts` or `fix_conflict_ui`.
- **Activity keeps a push's progress once.** An op's Activity details listed every
  `Counting objects: 2% (1/44)` update on its own line; each phase now shows its last state.
- **Clone on Windows.** A destination like `F:\Projects\repo` is accepted; the form wanted a path
  starting with `/` (#26). A local source path can be a Windows one too, on Windows.

## [1.6.0] - 2026-11-06

### Added

- **Several accounts on one forge.** Settings › Accounts can hold more than one GitHub,
  GitLab or Forgejo account per host (a private account and a work one, say), each with its own
  token, status and avatar. Add another account with the same host and a different user's token;
  adding the same user's token updates theirs, and Replace token takes only that user's. The
  host's first account is its default, marked once it has another. Settings › Repository › Forge
  account, shown where a repository's host has more than one, chooses which one its merge
  requests, stacks, forks and avatars use; Automatic names the default it uses. The first account
  keeps its keyring entry's name, so going back to 1.5.0 still finds its token.

### Fixed

- **Git commands no longer hang for good (seen on macOS).** Now and then a git command, a
  status refresh say, stopped before git even started and never came back: that repository's
  status no longer refreshed, and the git processes that ended beside it stayed as zombies.
  GitVolt started git by forking, the whole app copied first, and in Chromium's runtime the copy
  can wait for good on a lock another thread held at that moment. Git now starts without a fork:
  GitVolt finds it in the `PATH` itself, and a network operation starts in a session of its own
  only when GitVolt has a terminal (run from a shell).
- **Split diffs open with both sides at the first change.** A file opened again, its first
  change where the editor was last scrolled to, no longer had its old side jump back to the top
  a few frames on, the two sides then scrolling together out of line.
- **The editor's find widget takes clicks.** In a diff or a file, Previous and Next Match, the
  Match Case, Whole Word and Regex toggles and Close work when clicked after the pointer rests on
  them: their tooltip no longer wraps over the button and takes the click (it flickered there).
- **A file's Discard runs once.** Clicked again while it runs, from the row's button, its menu
  or the keyboard, it no longer sends a second discard that failed with an error: the row's
  Discard shows a spinner and its Stage and Discard wait for the answer. Discard unstaged runs
  once at a time too, as Discard all already did.
- **Discarding a file is quicker in a large repository.** A one-file discard reads that file's
  status only, and its undo snapshot edits the trees along the file's path instead of reading
  and writing an index of the whole tree: about 0.3 s in a 60,000-file repository, from about
  1 s. Undo and Redo restore the same contents as before.

## [1.5.0] - 2026-11-05

### Fixed

- **Activity log.** A push's, clone's or fetch's entry keeps each progress phase's final line
  (`Writing objects: 100% (110/110), done.`) instead of hundreds of percentage updates.
- **macOS: the traffic lights are centred in the title bar** on macOS 26 too, where they sat a
  few pixels high.
- **The window comes back on screen when a monitor goes.** Unplugging the monitor GitVolt was on
  no longer leaves the window at the remaining screen's edge, too little of it showing to drag
  back: it's centred on the main screen.
- **Activity log.** An expected non-zero exit (a missing git-lfs, an unset config key) no
  longer shows in red as a failure.
- **Profile menu.** The profiles' rows have no tooltip; it was a leftover note, and the label says it all.
- **The window's light or dark appearance follows GitVolt's theme, not the OS's.** On macOS a dark
  theme with the system in light mode no longer draws the unfocused traffic lights as black
  circles, or a system title bar white.

### Added

- **Git flow.** Set it up with Set up git flow… (the palette, or Settings › Repository): the
  production and development branches, the feature, release and hotfix prefixes and the version
  tag prefix, kept in the repository's git config where the `git flow` command line reads them
  too. A Git Flow panel in the sidebar lists those branches by kind; its + starts one from the
  right base and checks it out. Finish… on a branch's menu merges it (`--no-ff`) into the
  development branch, or a release or hotfix into the production branch and then the development
  one, tags the release, and deletes the branch: one step, one Undo. A merge that would conflict
  isn't started: the finish stops before it and offers to make that merge, and finishing again
  afterwards picks up where it stopped.
- **Window buttons move the window.** On Windows and Linux, dragging from GitVolt's title bar's
  minimize, maximize or close moves the window instead of pressing the button, as a GTK header
  bar's do; a click still presses it. So do the tab bar's Open repository, notifications and
  Settings buttons.
- **A profile can have no name.** Leave the name empty in New profile… or Edit profile… and the
  profile switcher shows just its color; menus call it Unnamed profile.
- **Tabs in the title bar.** Settings › Appearance › Title bar is one choice: Separate (the title
  bar above the tabs), Combined or System (the system title bar switch before). Combined puts the
  tabs in the title bar, as in a browser, on every platform: no title bar row, 30 px more for the
  repository. The traffic lights (macOS) or the window buttons sit in the tab bar, and an empty
  space before the bell always moves the window, however many tabs are open (the tabs scroll
  first). To leave the tabs more room, the row's buttons and the tabs' minimum width are a little
  narrower. A change takes effect when GitVolt restarts, and a Restart GitVolt button under the
  choice does that; an X11 session always has System. The Window group is now above Fonts.
- **Settings: choices as button groups.** A choice of a few (Density, Title bar) is one row of
  joined buttons, the chosen one highlighted, instead of radio buttons; the arrow keys move
  between them.
- **Restart GitVolt asks about unsaved edits.** The update dialog's Restart, and the Title bar's,
  ask "Discard unsaved changes?" first, as closing the window does, and save the settings and
  tabs before GitVolt goes.

## [1.4.1] - 2026-11-01

### Changed

- **Graph columns grow as wide as you drag them, even in a narrow window.** A column's handle is
  no longer limited by what the columns to its right can give: past the window's width the graph
  scrolls sideways, header with it. A Commit message width you set by hand is kept as the window
  narrows, and widening one column no longer shrinks Author, Date or a hand-set Message. A
  Message you never resized still fills the table as before. Double-click its handle (or press
  Enter on it) to make it fill again.

### Fixed

- **Menu rows take the pointer as soon as it's on them.** Moving down a menu whose rows open
  submenus (☰ above all, and a context menu's Checkout, Create worktree from, Open in) no longer
  keeps the previous row and its submenu until the pointer nears the next row's label or rests
  there. Only a move heading into the open submenu holds it, as before, so a diagonal into it can
  still cross the rows below.
- **Closing GitVolt no longer crashes it on Linux.** Quitting (the title bar's ✕, Alt+F4, the
  window menu) could end in a segfault, or a Chromium check failure after the GPU process
  restarted, as GitVolt shut down. The window now waits for Chromium to take its own windows
  out of it before it goes, and GitVolt quits after that.
- **A remote added, renamed or removed in a terminal shows up without a restart.** GitVolt kept
  the repository's config from when it opened it, so the sidebar left out a new remote's
  branches, even after a fetch, and the lists of remotes didn't have it. A change to
  `.git/config` is now picked up at the next refresh, which the change itself triggers.

## [1.4.0] - 2026-10-30

### Added

- **Press, drag, release to pick from any menu.** Press a menu's button (the profile picker, ☰,
  a toolbar ▾, a dropdown in Settings, the branch presets ▾, the branch picker, a font list),
  or right-press for a context menu, drag onto an item and release: it's picked, as on a native
  menu. A plain click still opens the menu and leaves it open; a release on a disabled item, a
  separator or outside the menu picks nothing.
- **Hold Undo, Fetch or Push to open its ▾ menu.** Holding a toolbar button that has a ▾ for
  0.4 s opens the same menu; drag onto an item and release to pick it, and the button itself
  doesn't run. A shorter press is a click.

### Changed

- **The toolbar's ▾ is attached to its button.** Each ▾ forms one split button with its button,
  lit as a pair under the pointer, and separate actions sit further apart (12 px, was 4).

## [1.3.0] - 2026-10-30

### Added

- **GitVolt draws its own title bar on Linux, Windows and macOS**, 30 px above the tab bar: ☰ (moved up from the
  tab bar) at its start, the window's title in the middle. On Linux (in a Wayland session) the
  window buttons sit where GNOME's `button-layout` puts them (stock GNOME: close only; a
  left-side layout puts them before ☰), and the bar behaves like the desktop's: dragging its
  empty space, or the tab strip's, moves the window (edge tiling and snapping included), a
  double, middle or right click does what GNOME's title bar settings say (maximise, lower, the
  window menu), and the window's edges and corners resize it. On Windows the bar ends with flat
  minimise, maximise and close buttons (close turns red under the pointer), dragging its empty
  space or the tab strip's moves the window (Aero Snap included), a double click maximises, and
  a right click or Alt+Space opens the window menu; the window keeps Windows' own border and
  shadow, which resize it, and its top edge resizes it too. On macOS, Apple's traffic lights
  sit at the bar's start, centred in it, and there are no buttons on the right; dragging the
  bar's or the tab strip's empty space moves the window, and a double click does what System
  Settings › Desktop & Dock says (zoom, minimise or nothing). In full screen the traffic lights
  hide, and ☰ moves to the corner. **Settings › Appearance › Use the system title bar** brings
  back the system's title bar, from the next start.
- **macOS: Window › Enter Full Screen (Ctrl+Cmd+F).** The menu bar had no full screen item, so
  Ctrl+Cmd+F did nothing; it now enters full screen and, as Exit Full Screen, leaves it.

### Fixed

- **A review that only commented shows.** The Reviews card said "No reviews yet" (and the hover
  card nothing) while the only reviews were comments; it now says "Reviewed by …", beside a
  pending review request too. On Forgejo, whose request list names approvers too, a reviewer
  who approved or commented showed as still requested: GitVolt now reads who is asked from the
  PR's reviews. A comment shows while its request stays open (it can still be withdrawn, and the
  PR still needs a review); an approval or a change request answers it; a dismissed approval
  falls back to the comment before it. The Review requested filter leaves out a PR you've
  answered, reading the reviews of each PR that lists you.
- **Forgejo's Create token** opens Forgejo's new-token form (`/user/settings/applications/tokens/new`),
  and a host pasted as an address (`https://git.example.dev/`) is detected by its host, so a Hosts
  setting or the host's name picks its forge instead of the GitLab default.
- **A Forgejo (or GitLab) on any host name is recognised** when you add an account: a host whose
  name doesn't say is asked which forge it runs, without a token (`/api/v1/version`, then
  `/api/v4/version`), once you leave the Host field or click Create token or Add account, so a
  self-hosted Forgejo such as `git.example.dev` picks Forgejo by itself.
- **Custom themes in the editor:** switching to a custom theme left the editor in the old
  theme's colours, and after a restart the editor failed to load with "Illegal theme name!".
  Should the editor ever refuse a custom theme's colours again, it falls back to the base
  theme's instead of failing to load (#14).
- **A commit's description starts at its top** when you select another commit; it kept the
  previous one's scroll position. A refresh of the same commit (after a fetch) keeps your
  place (#13).
- **Avatars for GitHub's private commit emails.** An author whose commits use
  `<id>+<login>@users.noreply.github.com` ("Keep my email addresses private") now gets their
  GitHub avatar even without a GitHub account in GitVolt: the core asks
  `avatars.githubusercontent.com` by the numeric user id alone, with no token, when both avatar
  settings are on. Noreply addresses also reach the repository's own forge project again; they
  still skip Gravatar. (#12)
- **macOS remembers folder permissions across updates.** The app is now signed with a stable
  self-signed certificate instead of an ad-hoc signature, which changed with every build. After
  one more round of prompts with this update, folder access (Downloads and the like, in Privacy &
  Security) carries over to later updates. The Keychain still asks again after an update: it
  keys its "Always Allow" to the build itself for apps without an Apple Developer ID (#11).

## [1.2.0] - 2026-10-29

### Added

- **Forgejo.** Forgejo is the third forge, beside GitHub and GitLab: add an account for Codeberg
  or your own instance (Gitea works too) in Settings › Accounts, with a token that has the
  `read:user`, `write:repository` and `write:issue` scopes. Its pull requests get badges, the
  sidebar list, the PR view (checks from commit statuses, reviews, replies, reactions, edits,
  merge with Forgejo's merge styles, auto-merge, updating the branch), Create PR with templates,
  and stacks. A remote on codeberg.org or on a host named after Forgejo or Gitea shows the
  Forgejo mark; any other host can be set to Forgejo in Settings › Hosts. Line comments from the
  diff, a line or a range, are kept in GitVolt until you submit the review, then go in with it as
  one review; drafts don't outlive the app. Suggested changes use Forgejo's own ```suggestion
  blocks. Requesting changes needs a message on Forgejo. Threads resolve and unresolve on a
  Forgejo with its resolve API (forgejo/forgejo#14873); an older one says it can't.
- **A Submodules panel in the sidebar**, as in GitKraken, in a worktree that has submodules: each
  submodule by path, with its state when it isn't at the recorded commit ("new commits", "not
  initialised", greyed, or "conflicted") and a hover card with its URL, the recorded and the
  checked-out commit. A double-click (or Enter) opens it in a tab, or initialises one that isn't
  checked out yet. Its menu has Open in a tab, Update (Initialise), Copy path, URL and commit id,
  Open in file manager and Remove submodule (`git rm`, after one confirmation; the removal is
  staged for you to commit). The panel's + and the palette's **Submodules: Add…** add one
  (`git submodule add`, with an optional path and branch).
- **German date format.** Settings › Graph › Date format has `26.09.2026 15:14`.
- **Editor font and display settings.** Settings › Diffs and editors has an Editor group: font
  size (moved from Appearance; Ctrl+= / Ctrl+- / Ctrl+0 over an editor still change it, and the
  field follows), font family (picked from the installed monospace fonts, or all of them, with a
  preview panel of code in the editor theme's colours), font ligatures, line height, tab width,
  show whitespace (none, at boundaries, everywhere), the minimap, and sticky scroll. They apply
  at once to every diff, file view, the working copy and the merge editor, and the rendered Markdown's
  code takes the same font. Tab width only changes how tabs look, never a file's text.
- **JetBrains Mono bundled as the default editor font** on every platform, with its bold and
  italic, for Latin, Vietnamese, Cyrillic and Greek; other scripts fall back to Noto Sans Mono,
  Ubuntu Sans Mono or Liberation Mono. It loads from the app, never the network.
- **Reading and UI font settings.** Settings › Appearance › Fonts: a reading font, text size,
  line height and line width for rendered Markdown (the Markdown view, the rendered diff, MR/PR
  descriptions and comments), and a UI font for the rest of the app. Code in Markdown keeps the
  editor font, at the reading size. Over rendered Markdown, Ctrl+= / Ctrl+- / Ctrl+0 and
  Ctrl+wheel now change the reading size; over an editor, the code size, as before. The defaults
  look as before. Each font, the editor's too, is picked from a list of the installed fonts drawn
  in their own font (type to filter, ↑/↓, Enter), and the one under the pointer or the arrows
  previews in a panel under the picker, at the setting's size and line height, before you pick
  it. What a font lacks draws in the default's fallbacks; one that's set but not installed says
  so. Custom font list… takes a CSS font-family list.
- **−/+ buttons on number settings.** They step at once (held, they repeat), as do ↑/↓ (Shift: by
  ten) and the wheel over a focused field; scrolling the page never changes a value. Typing still
  applies on Enter.

### Changed

- **Theme has its own Settings page,** after Appearance: the theme cards, graph lane colours and
  colours. Appearance has density and fonts.

### Fixed

- **Vietnamese and other stacked accents drawn on the wrong letter in code views on Linux**
  ("tối thiểu" looked like "tôí thiêủ"): Monaco's default font fell back to DejaVu Sans Mono,
  which offsets them onto the next letter. The text itself was always right.

### Security

- **Dependencies:** updated gix (0.88 to 0.90), DOMPurify (3.4.16 to 3.4.17) and rustls (0.23.45
  to 0.23.46) for their security advisories. None affected GitVolt: gix's lets an untrusted
  repository's `.git/config` turn off its `.git` path checks, but GitVolt never checks files out
  with gix (git does that); DOMPurify's need options Mermaid doesn't use; rustls's need ECH, a
  custom session store, certificate compression or a post-quantum key exchange, which the forge
  connection doesn't use.

## [1.1.0] - 2026-10-27

### Added

- **Remove a worktree together with its branch.** Remove worktree, on a worktree's row in the
  sidebar and now on its WIP row in the graph too, has a With branch choice that also deletes the
  worktree's local branch, after one confirmation naming both. A branch checked out in another
  worktree offers Delete with its worktree beside its Delete. The branch delete can be undone;
  removing the worktree can't (#9).
- **Hide a whole folder of branches.** Alt+click a branch folder in the sidebar, or choose Hide
  folder in its right-click menu, to hide every branch under it, also the ones created there
  later; the repository keeps the folder with its other hidden branches. A branch you show inside
  it stays shown, and Show folder brings the whole folder back. A folder looks hidden when it is,
  or when every branch under it is (#7).
- **Fork marks for branches and tags you hid by hand.** A preset's new option "Also for branches
  and tags hidden by hand", under "Mark where hidden branches fork", marks where those branches and
  folders fork too, and where the commits only hidden tags keep fork, with the same hover list and
  Show; a tag's row has a tag icon. It's off by default, so nothing changes until you turn it on.
- **Hide tags, and whole tag folders, as you hide branches.** Alt+click a tag chip or a tag in the
  sidebar, use the eye on its row, press H, or choose Hide tag in its menu; a tag folder such as
  `archive/` hides with Alt+click, its eye or Hide folder, also for tags created there later. A
  hidden tag's label leaves the graph, and so do the commits only it keeps, such as an archived
  branch's; a commit a shown branch or tag still reaches stays. Going to a hidden tag shows it
  again for the session. The preset settings list hidden tags with a tag icon.
- **Tags say where they are.** After each fetch, GitVolt also lists each fetched remote's tags
  (`git ls-remote --tags`), so a tag's chip in the graph shows the source icons a branch's does:
  each remote that has the tag at the same commit, the laptop when no remote has it, and in
  orange a remote whose tag of that name points at another commit. A tag's menu offers Push only
  to a remote that doesn't already have it, and Delete's Remote and Both only for a remote that
  has it. Pushing or deleting a tag in GitVolt updates its chip at once. Before the first fetch a
  tag shows no source icon.

### Changed

- **A right-click menu too tall to fit below the pointer shifts up just enough** instead of
  opening upward, so its first rows stay by the pointer.
- **Hidden branches look quieter in the sidebar, and hide or show in one click.** A hidden branch
  or folder fades, with an eye-off in place of its icon, instead of being struck through with a
  "hidden" word at the end of the row; its MR/PR badge stays, faded. Hovering a branch or branch
  folder turns its icon into a button that hides or shows it, as Alt+click does, and H does the
  same for the focused row. The trunk and the checked-out branch have no such button.

### Fixed

- **Double-clicking a remote branch whose local branch is checked out in another worktree** now
  switches to that worktree and fast-forwards the branch there (asking first if it has diverged),
  instead of refusing.
- **A merged MR/PR's commits no longer linger in the graph** after its branch is deleted: the
  commits GitVolt fetched to compare it are dropped when you leave Compare.
- **The WIP panel no longer overlaps itself in a short window.** The file lists shrink to a row
  each instead of drawing over the commit box, and the commit box compacts; mid-conflict the
  Conflicted list keeps its row.
- **A hidden branch no longer leaves its label in the graph.** A branch you hide, or a preset
  hides, loses its label even where its commits stay because another branch shares them (a deploy
  marker on the trunk, say); tags and other branches' labels there stay. The sidebar still lists it
  as hidden, with Show. (#6)
- **A branch checked out in another worktree can be hidden.** Hide branch and Alt+click now hide
  it, and that worktree's WIP row leaves the graph with it; the sidebar still lists the worktree.
  A preset's rules still keep checked-out branches shown, and the tab's own checked-out branch
  always shows. (#8)
- **A collapsed branch's line no longer runs off the bottom of the graph.** With Pull together,
  hiding a branch that shares commits with a collapsed one could put a collapsed run's oldest
  commit above a commit of the same branch that has it as parent, whose line then ran on past the
  last row. That oldest commit now stays at its date. A run that a commit of the branch's other
  line (its remote one, say) has a parent in now shows in full, whatever the placement.
- **Tooltips and hover highlights clear when the pointer leaves GitVolt** (Linux, with GPU
  compositing). Moving the pointer onto another window, or past GitVolt's edge, could leave a
  commit message's tooltip and the row's highlight up until the pointer came back.

## [1.0.0] - 2026-10-23

### Added

- **Stage, unstage and discard from a right-click in the WIP lists.** A folder's menu stages,
  unstages or discards its files, as its hover buttons do; a section's header and the list's empty
  space offer Stage all, Unstage all, Discard unstaged and Discard all changes; the graph's WIP row
  has Discard all changes too. A folder's Discard and Discard all arm in place; all can be undone.
- **Drag a branch onto another to merge or rebase it.** In the graph, drop a local branch's chip
  on another local branch's chip: a menu at the pointer merges it in (or fast-forwards), rebases
  onto it, or opens the interactive rebase. A branch that isn't checked out is checked out first.
  Thanks to @Steven-Cleys (#5).
- **A refresh button for merge requests and pull requests.** The MR/PR view's header and the
  sidebar's MR/PR section each have one that asks the forge now, without waiting for the next
  poll: the view's refreshes that MR/PR (details, discussion, pipeline, approvals), the sidebar's
  the list and the badges. The icon turns while it runs. A refresh while one is running joins it,
  and none is sent while the forge's rate limit is spent. "Refresh the MR/PR" and "Refresh the
  MR/PR list" are in the command palette too.
- **Branch presets.** A button right of the sidebar's branch filter switches the graph between
  views: All (today's graph), All, collapsed, Mine, and presets you make from rules (show, hide or
  collapse branches by trunk, checked out, author, name, remote or local, age, merged). A click
  steps to the next preset, ▾ lists them all; Settings › Branch presets edits, reorders, copies
  and pastes them.
  - A collapsed branch keeps its newest and oldest commits around a dotted "⋮ N more commits" row.
    Hovering or clicking it opens the hidden commits over the graph, lined up with its lanes,
    without moving any rows; "Expand in graph" unfolds the branch until you collapse it again from
    its menu (Collapse branch; Fold merged branch on a merge), or switch presets. A branch whose
    local and remote have diverged collapses each line on its own, so both tips stay rows.
  - A preset can fold branches merged into the trunk into their merge commit, which keeps its merge
    line, ending in dots in the row below, and says "⋮ N folded commits". Where hidden branches
    fork, one dotted stub in a lane of its own curves into the commit ("⋮ N hidden"); hovering it
    lists them with Show. Both take lanes like real lines, so nothing overlaps them.
  - Hide branch and Show branch in a branch's menus, or Alt+click its chip or sidebar row, make the
    repository's Custom preset. Hidden branches stay in the sidebar, struck through.
- **Load older commits.** A row at the bottom of the graph loads the next batch of history and
  keeps your place. The extra history unloads a few minutes after you're back near the top.
- **File colours.** Per repository, scopes of path patterns (`**/tests/**`, `*.snap`) tint their
  files in every file list and the open file's header, JetBrains style. A scope's folders can start
  collapsed in tree view. A file's right-click menu offers "Colour `*.ext` files…" and "Colour
  folder…"; Settings › File colours orders, edits and shares the scopes, with starters for tests,
  generated files and docs. Hovering a folder in tree view shows the line totals of the changed
  files under it, so a collapsed generated folder still says how much it adds.
- **Theme editing.** Change any colour of a theme, or its graph lane colours (drag to reorder),
  with GitVolt's own colour picker in OKLCH, so changing lightness never shifts the hue (hex too,
  and opacity on translucent colours; the mouse wheel steps a slider by 1). A built-in theme becomes
  "<theme> (Custom)" and stays untouched. Themes copy as JSON, export to a file and paste back in.
  "Edit mode", on any theme, shrinks Settings to a floating editor so you see the whole app change
  as you edit; the live preview beside the colours is the graph's own drawing. Lane colours you
  changed before become a custom copy of their theme.
- **Relative dates.** Settings › Graph › "Show relative dates" ("5 minutes ago"); hovering a date
  shows the other form.

### Changed

- **Settings is redesigned.** A larger window with a search box over every setting and pages in
  three groups: GitVolt, the profile and the open repository. A setting changed from its default
  shows a ↺ to restore it. Git identity shows who commits are made as in the open
  repository.
- **File lists open as a tree by default.** The working-copy sections, commit details, compare and
  merge request changes show folders first until you switch to Path; a mode you already picked is
  kept.
- **Chromium 154,** with its security fixes. After a crash, GitVolt no longer reopens hidden
  windows from the last run that kept it running once you closed it.

### Removed

- **Upgrading from GitBolt (0.6 and earlier) is no longer handled.** GitVolt's packages don't
  replace a GitBolt install, and GitBolt's settings, accounts and undo history aren't moved over:
  install GitVolt fresh.

### Fixed

- **Tooltips and hover cards close when the pointer leaves the window,** or the window loses
  focus; they could stay up after a quick move off the window's edge.
- **Ctrl+click on a link in a diff or file opens it in your browser.** It opened a bare Chromium
  window of GitVolt's own instead.
- **The window should reopen on the monitor you left it on, at the size you closed it at.** With
  several monitors, GNOME could open it on another one, the one it picked, and shrink a window
  wider than that monitor to fit. Once the window is shown, GitVolt now checks where it landed
  and, if it's elsewhere, moves it back and then restores its size. The window stays invisible
  until it's in place, so it no longer flashes on the other monitor first. A window that filled
  most of the screen could also come back a bit smaller, because GNOME maximized it on opening
  and shrank it when GitVolt unmaximized it. It now reopens at exactly its last size.

## [0.7.8] - 2026-10-20

### Changed

- **Syntax highlighting no longer slows the app down.** Files are now highlighted in the
  background, off the UI thread: a diff that opens far down a long file colours the lines you see
  first, scrolling and typing stay smooth while the rest is done, and a diff you've seen before
  is coloured as soon as it opens. Typing in the working-copy editor re-highlights only as far as
  your change reaches.

- **Cherry-pick a commit already on the branch,** to bring back a change a revert undid. A
  commit whose changes are still there stops as an empty pick.

- **A commit selects itself when it takes the WIP's place.** When the working changes you were
  looking at are committed or amended, here, in a terminal or by an agent, the new commit is
  selected instead of nothing, in any worktree. A file you had open stays open on the commit's
  diff of it, in the same view and at the same place; one the commit doesn't change closes.

### Fixed

- **Clicking a search result adds the reviewer.** In the reviewer, assignee and label searches
  (Create MR/PR, the MR/PR view, Edit), a click on a match did nothing under GNOME: the list
  closed as the button went down, so only the arrow keys and Enter could pick.

## [0.7.7] - 2026-10-19

### Changed

- **The update dialog shows every version you are skipping.** Updating from 0.7.4 to 0.7.6
  now lists the release notes of 0.7.5 and 0.7.6, newest first, each under its version and date;
  before, it showed only the newest.

### Fixed

- **No more high CPU while an update waits.** The status bar's "Update to …" pill glowed by
  repainting every frame, which kept GitVolt busy for as long as the update went uninstalled. It
  now glows a few times when it appears, on the GPU, then stays still.

## [0.7.6] - 2026-10-19

### Added

- **Drop commit:** right-click a commit on the current branch and choose Drop commit to rebase
  the branch without it, with no editor. Click the row again to confirm; Undo brings the commit
  back.

- **Switch a remote to SSH from the password prompt:** when git asks for a username or password
  for an HTTPS remote, the prompt offers "Use SSH for origin instead" and shows the SSH URL it
  will set (the forge's own, when you have an account there). Click it and GitVolt switches the
  remote and runs the fetch, pull or push again. If SSH fails too, the error offers Switch back
  to HTTPS.

### Fixed

- **Queued actions follow the branches you queue.** Queue a checkout behind a slow push and the
  menus, double-click, the branch picker, Push, Pull and the palette now act on the branch that
  checkout lands on, so you can keep queueing; before, they still offered the actions of the
  branch checked out now. Queued resets and new branches you check out count too.

## [0.7.5] - 2026-10-19

### Added

- **A button to jump to your changes:** while the current worktree has changes, the toolbar
  shows their count left of Actions and Search ("3 changes"), tinted orange. Click it, or press
  Ctrl+Shift+G (Cmd+Shift+G on macOS), to select the WIP row from anywhere. A file you had open
  stays open on its working-directory diff when your changes touch it too, and closes otherwise.
  The button stays pressed while the WIP row is selected.

## [0.7.4] - 2026-10-19

### Fixed

- **macOS: folder buttons work.** Open directory, Settings › Default repos directory › Choose…,
  Your repos' add and scan, and Create Worktree's Choose open the system's folder picker; they
  did nothing before (#2). Open With › Other… is there too, choosing an app to open the file in.
  Thanks to @Steven-Cleys (#3).

## [0.7.3] - 2026-10-18

### Fixed

- **No more `git lfs version` storms:** without git-lfs installed, every focus of the window
  (each click, under GNOME) ran `git lfs version` in every open repository. It now asks at most
  once a minute, once in all, and only for repositories that use LFS.

## [0.7.2] - 2026-10-18

### Added

- **A chip for a worktree with a detached HEAD:** a worktree with no branch checked out now has
  its own chip in the graph at its HEAD commit, with its folder name and the worktree icon, so
  the commits it keeps in the graph are explained. The current worktree's chip also says
  "(detached)". Double-click it to switch the tab to that worktree (a click selects the
  commit), or right-click it for the worktree's menu. Hover it to see the path.

### Fixed

- **The graph shows the new tip after a rebase:** when a rebase you started finishes (plain,
  interactive, Continue, or a pull with rebase), the graph scrolls to the new HEAD if it is off
  screen. The same goes for a merge, reset, cherry-pick, revert or amend that moves HEAD. A
  fetch or a change made outside the app does not scroll.

## [0.7.1] - 2026-10-15

### Added

- **Mark a folder resolved:** right-click a folder in **Conflicted** (Tree view) and pick **Mark N
  files resolved** to stage each conflicted file in it as it is, after regenerating them, say. If
  some still have conflict markers, the row arms first and says how many. One Undo puts them all
  back.

### Changed

- **Merge tool, pick order:** a conflict's output holds the ticked lines of the side you ticked
  first, then the other's, so ticking Incoming then Current puts Incoming's lines first. Unticking
  a side and ticking it again moves it to the end.
- **Merge tool, first conflict:** a file opens in the merge tool at its first conflict, or with
  saved work, at the first one still to resolve. Coming back to it (another file, or its tab shown
  again) keeps your place.

- **Interactive rebase, bottom row:** Squash and Fixup are greyed out on the commit replayed first
  ("Nothing below to fold into"), and S and F refuse it. Squashing a selection that includes it
  makes it a Reword with the combined message, and fixing it up leaves it a Pick, so squashing the
  whole branch works.

### Fixed

- GitVolt no longer crashes at startup on Ubuntu systems where AppArmor denies user namespaces
  outright ("credentials.cc:131] Check failed: . : Permission denied (13)"). It uses the setuid
  sandbox helper directly there; the sandbox stays on.

### Removed

- **GitBolt's paused rebases:** a rebase GitBolt left paused can no longer be continued in GitVolt;
  finish or abort it in a terminal.

## [0.7.0] - 2026-10-14

### Changed

- **New name: GitVolt.** GitBolt is now GitVolt, at github.com/GitVoltApp/gitvolt and
  https://gitvolt.com/.
- **Settings move with it.** The first start moves GitBolt's settings, profiles, undo history,
  forge cache, logs and the UI's saved layout and drafts to GitVolt's folders, and each forge
  token to GitVolt's keyring entry the first time it's used. On macOS the Keychain may ask once
  per token.
- **Packages replace GitBolt's.** The `.deb`, RPM and Arch packages (`gitvolt`) remove GitBolt's;
  the Windows installer and MSI remove GitBolt's install; on macOS, `GitVolt.app` replaces
  `GitBolt.app` when the update restarts, and offers to move one left beside it to the Trash.
- **Other names:** the command is `gitvolt`, the environment variables start with `GITVOLT_`, and
  Dock or taskbar pins of GitBolt need pinning again.
- **Diff toolbar:** the **File View** and **Diff View** labels (and the other buttons) stay on one
  line in a narrow panel, and **File View** no longer shows the buttons that only apply to a diff
  (**Previous change** and **Next change**, **Hunk**, **Inline**, **Split**, **Ignore whitespace**).

### Fixed

- Your branch's remote copy on another commit (`origin/main` after a fetch, or diverged) offers
  **Merge** and **Rebase** in its menu; its label shares your branch's name, so it offered neither.
- **Quit** (the menu and the command palette) closes GitVolt; it failed with "Command
  plugin:window|close not allowed by ACL".
- A new worktree's WIP row no longer flashes absurd counts (every file added and deleted) while
  `git worktree add` is still writing its checkout; it appears once the checkout is done.

## [0.6.1] - 2026-10-13

### Changed

- **Updates** also look for the project under its new name, GitVolt (`GitVoltApp/gitvolt` on
  GitHub, packages named `GitVolt_…`), so this version can update into it. Until that
  repository exists, they come from `GitBoltApp/gitbolt` as before. On macOS, GitVolt.app takes
  GitBolt.app's place; on Arch, the update removes the `gitbolt` package that `gitvolt` replaces.
- **New app icon:** two graph lanes, one cool and one warm, branch from a commit and merge into
  another, outlining a bolt. Its commits are drawn as the graph draws them: a ring in the lane's
  colour. Small sizes use a bolder version of the same mark.

### Fixed

- A signed commit's status card wraps git's message (such as an unknown key's), and the pointer
  can move into it to read or copy the text; the message scrolled sideways in a card that closed
  on the way to the scrollbar.
- The hex view's right-hand bar scrolls like the other diffs' overview ruler: a click jumps there
  and keeps dragging, the slider drags from the point grabbed, and the wheel scrolls.
- Compare with working tree against an older commit lists binary files (images and the like)
  changed in a later commit; they were dropped as unchanged.
- A submodule with uncommitted changes inside, still at its recorded commit, no longer offers a
  hunk to stage in the working-copy diff; it is refused like any submodule change.
- A narrow details panel's file toolbar (Collapse all, Path/Tree, View all files) no longer
  overlaps itself: at the panel's narrowest its buttons show as icons, named by their tooltips.
- A working-copy diff's toolbar shows its staging Undo and Redo again. They were drawn midway down
  the diff's right edge instead, under the scroll strip, where they showed as a stray arrow and
  couldn't be clicked.

## [0.6.0] - 2026-10-12

### Added

- **Audio, video and font previews** in the diff and File View, in place of a hex dump: a player
  for each side (old and new side by side, as images are), and for a font its name, a pangram at
  a few sizes and its Basic Latin glyphs. A format the app can't play says so, with Open in and
  the hex view; the **Hex** toggle shows the bytes any time.
- **PDFs show as pages** instead of a hex dump: File View shows the file's pages, with selectable
  text; Diff View shows the old and new versions side by side, scrolled in step, page beside page.
  Fit width or zoom (the slider, Ctrl+wheel); **Hex** still shows the bytes. A PDF over 2 MB asks
  before it loads, as a large image does.
- **CSV and TSV files as a table.** File View shows a `.csv` or `.tsv` file as a table, its
  header row and row numbers staying in view as you scroll, numbers right-aligned; Diff View lines
  the rows up, added rows green, removed red, a changed row's cells marked. **Source | Table** (or
  Mod+Shift+V) switches, remembered apart from Markdown's. A very large file shows its source.
- **Rendered HTML files.** An `.html`, `.htm` or `.xhtml` file gets a **Source | Rendered**
  toggle in File View and Diff View (its own pick, Source by default). Rendered shows the page as
  a static preview in a sandbox: its scripts don't run and nothing is fetched, with its relative
  images and stylesheets read from the repository. A diff shows the old and new pages side by
  side. When a page uses scripts or files from other hosts, a bar names them, with **Open in
  browser**.
- **Submodules**, in repositories that use them: a submodule's row in the changes says
  "submodule: new commits" (or "modified content" when that's all, or "not initialised"), and its
  diff names each commit's subject. Staged, it's one row on the staged side: edits left inside it
  are committed in the submodule, not split into an unstaged row.
  From the command palette, **Submodules: Update** (Mod+Alt+B; it asks before leaving commits on
  no branch behind), **Submodules: Sync URLs** and **Submodules: Open in a tab…** (Mod+Alt+O); a
  submodule row's menu has Open in a tab and Update this submodule. Each says the git command it
  ran.
- **Git LFS**, in repositories that use it: diffs, File View, image diffs and File History show
  an LFS file's real contents from the local LFS store, never its pointer. One that isn't
  downloaded says so, with its size, **Download** and **Show pointer**. File lists mark LFS files;
  the palette has **LFS: Pull** and **LFS: Fetch**; a file's menu has **Track \*.ext with LFS**
  and **Stop tracking \*.ext** (undoable). Without git-lfs installed, the status bar says so.

- **Apply a suggested change** to your working copy: a review comment's suggestion, in the diff's
  cards or on the MR timeline, has **Apply** when the MR's branch is checked out at its head and
  the lines it replaces are unchanged. It edits the file (no commit, nothing sent to the forge),
  and Undo takes it back. Otherwise Apply says why it can't: another branch or commit, the lines
  changed since, a comment on an older version, or already applied.
- **Open in default app** in a file's **Open in** menus: the file in the app your system opens it
  with, or **Open in browser** for an HTML file. A commit's version opens as the file itself when
  it hasn't changed since (an HTML page's stylesheets and images load), and as a temporary
  read-only copy when it has. A file the system would run as a program is never opened this way.
- **A note when committing to main in your fork.** Above Commit: changes for a pull request
  usually go on their own branch. **Create branch…** makes one at HEAD, carrying what's staged;
  **Dismiss** hides the note for that repository.
- **Go to the clipboard.** Press Ctrl+V (Cmd+V) outside a text field to go to what's on the clipboard: a
  commit hash selects the commit (in another open tab if it's there); an MR or PR link, `!12` or
  `#12` opens its view; a forge's commit or file link, or a file path with `:12` or `#L12-20`,
  opens it at those lines with the file selected; a branch or tag name selects its tip.
- **`.rpm` package** for Fedora 40 or later and openSUSE Tumbleweed, beside the `.deb` and the Arch package:
  `sudo dnf install ./GitBolt-<version>-1.x86_64.rpm`. It's the `.deb`'s files (the setuid
  `chrome-sandbox`, icons, desktop entry, license notices) with Requires in rpm's own form, so
  dnf and zypper fetch what it needs. GitBolt updates it itself, through dnf (zypper on openSUSE)
  and your password prompt, as it does the `.deb`.
- **Your repos filter and sort** on the Open screen: a filter box (by name or path) and a toggle
  between most recently changed first and A–Z, and one between one list and a list under each
  directory, both remembered. With more than one directory scanned,
  each repository is tagged with the one it was found in. A linked worktree has a tree icon, and
  its tooltip names the repository it belongs to.
- **Home folder as `~`** in the paths the Open screen and a worktree's card show (`~/repos/app`);
  tooltips keep the full path. Windows paths are left as they are.

### Changed

- **Push tags with branches** is turned on for existing settings once; turn it off again in
  Settings › Fetch › Push tags with branches.
- **Bringing an MR's or PR's branch up to date** is one split button in the merge panel: it runs
  the way you last chose in that repository (on GitHub, a rebase when the repository allows
  rebase merges, else a merge; on GitLab, Rebase), and its menu has the other way. It's offered
  whenever the branch is behind its target, worked out from your fetched commits, and not only
  when GitHub requires branches to be up to date.
- **In a fork, the graph pins the original project's trunk** (`upstream/main`) with your local
  main, even when main tracks your fork; your fork's own main is no longer pinned by default.
  The pin's Default tooltip says how the fork was told (the forge, or the `upstream` remote).
- **Open screen** sections no longer stretch across a very wide window: the layout is capped at
  1440 px and centred.
- **Clear button in filter boxes:** an × inside the right edge clears the filter, in the sidebar,
  file lists, pickers, the Open screen, Keyboard Shortcuts and the debug logs.
- **Overview ruler on every scrolling diff view:** CSV and TSV tables (with their changes marked)
  and PDFs get the 30px ruler the Source and rendered Markdown diffs have, in place of the slim
  scrollbar. The rendered Markdown diff keeps it even when nothing changed, while it scrolls.

### Fixed

- Go to the clipboard: View all files turns back off when the pasted file is closed, if the paste
  turned it on.
- Clicking or dragging on a rendered Markdown diff's ruler centres the view on the pointer; it
  settled too high while long documents finished rendering.
- Ctrl+Enter (Cmd+Enter) inside a dialog or popover submits the form you're typing in; it did
  nothing there before.
- On Windows, AltGr no longer triggers Ctrl+Alt shortcuts while typing (for example `{` on Czech,
  Hungarian or Polish layouts).
- **Compare** on a merged MR/PR shows the commit it landed as on the target (its merge or squash
  commit) against that commit's parent, fetching the remote when needed, and says so when it can't
  find it. It used to fetch the MR's own head as `origin/mr/<n>`, which the next fetch deleted.
  An open MR's head, fetched for Compare, now stays through later fetches too.
- A long MR/PR's discussion renders in faster: each step that renders a few more comment bodies
  redraws only those threads, not every thread on the timeline.

### Security

- Background workers (the code editor's, the Markdown parser's, PDFs') now run under the app's
  Content Security Policy too; before, only the page did.

## [0.5.0] - 2026-10-09

### Added

- **Inline review comments** on GitHub and GitLab. Open an MR's or PR's **Compare**, and a **+**
  in the diff's gutter comments on a line, or drag it over a range. The comment box has **Add to
  review** (Mod+Enter: a draft kept on the forge, as GitLab's draft notes or GitHub's pending
  review), **Comment now** and **Suggest change**. Threads and your drafts show as cards under
  their lines in every diff mode, outdated ones marked. A resolved thread folds into its author's
  avatar in the gutter, as on GitLab; F9 and Shift+F9 step between threads, and Mod+Alt+C comments
  on the cursor's lines. The rendered Markdown diff takes comments on a block's lines too.
- **Your pending review**, in a boxed panel in the MR view (your drafts, the summary and
  Comment, Approve or Request changes) and as a chip in the top bar ("Reviewing !12 · 3
  pending"). **Submit review…** (Mod+Alt+R) sends the drafts with it; if the forge refuses part of
  it, it says what went through, and trying again sends only the rest. **Discard** arms in place.
  A review left pending on the web comes back when its MR opens.
- **Suggested changes** show as a diff of the lines they replace, highlighted in the file's
  language: in the comment box's Preview, the diff's cards and the MR timeline.
- The diff panel's file list marks files with review threads; clicking the mark again steps
  through them.
- **Rebase from the merge panel:** when an MR's branch is behind its target, GitLab's **Rebase**
  and **Rebase without pipeline**, or GitHub's **Merge main in** and **Rebase onto main**
  (Ctrl+Alt+U).

### Changed

- **The pinned trunk is a pair:** your main branch and the remote branch it tracks both stay at
  the left of the graph. One behind the other, they share the leftmost lane; diverged, the remote
  branch's own commits take the next lane.
- A resolved thread on the MR timeline rolls up into one line, as GitLab shows it; a click opens
  it again.
- The MR view's buttons meet WCAG AA contrast in every theme.

### Fixed

- The MR view's "Its commits aren't fetched into this repository" stayed until the MR was
  reopened. It checks again after a fetch, and when you click it.
- A folder whose name is too long for the file list shows its full path on hover.

## [0.4.0] - 2026-10-08

### Added

- **macOS:** GitBolt runs on Macs with Apple Silicon (macOS 12 or later), from a `.dmg`: drag it
  to Applications. It's ad-hoc signed, not notarized, so the first launch needs
  `xattr -dr com.apple.quarantine /Applications/GitBolt.app` or System Settings › Privacy &
  Security › **Open Anyway**. Chromium runs sandboxed, as elsewhere. Shortcuts use ⌘, with a
  native menu bar. Folders open in a tab from Finder's Open With, the Dock icon or
  `open -a GitBolt <folder>`. Updates replace the app in place, then **Restart GitBolt**.
- **Tab groups:** drop a tab onto another to group them. A coloured chip names the group: click
  it to collapse the group, drag it to move the group, hover it for a list of its tabs, and
  right-click it for its colour, name, New tab in group, Save and close group, Ungroup tabs and
  Delete group. The group's tabs share a coloured line along their top. Drag a tab into or out
  of a group to join or leave it; a tab's menu also has Add to new group, Add to group and
  Remove from group. Saved groups reopen from the tab bar's right-click menu, and groups are
  kept with your tabs.
- Double-clicking the tab bar's empty space opens Open repository.
- **Front matter:** a Markdown file's leading YAML (`---`) or TOML (`+++`) front matter renders
  as a table of keys and values, and the rendered diff shows a changed value word by word.

### Changed

- A rendered Markdown diff opens at its first change, as the source diff does.
- A folder opened when GitBolt starts (or from a second launch) takes the empty Open repository
  tab instead of opening beside it.

### Fixed

- After closing a file in a long history, part of the graph's lanes stayed blank until you
  scrolled.

### Security

- **Dependencies:** KaTeX 0.16.47 to 0.18.10 (prototype pollution could bypass `trust`) and the
  DOMPurify copy bundled with Monaco 3.4.15 to 3.4.16 (`IN_PLACE` advisories), both pinned with
  npm overrides. GitBolt used neither vulnerable feature.

## [0.3.0] - 2026-10-07

### Added

- **Windows:** GitBolt builds, runs and installs on Windows 10 and 11: an NSIS installer (per user,
  no administrator rights) and an MSI (per machine), both unsigned for now, so SmartScreen warns.
  Chromium runs sandboxed, as on Linux. Editors and IDEs, File Explorer, Open with and the folder
  picker use Windows' own.
- **Updates from GitHub Releases.** GitBolt checks for a new release at startup and once a day
  (Settings › Updates, with **Include pre-releases**), and on Help › Check for updates. A pill at
  the bottom right downloads the package for your install, checks it against the release's
  `SHA256SUMS`, and installs it: through your desktop's password prompt (`pkexec`) on Linux, then **Restart
  GitBolt**; on Windows by starting the installer. GitBolt's own version is in the status bar.
- **Reply and resolve** (or unresolve) beside Reply in a resolvable thread (Ctrl+Shift+Enter).
- Software centre metadata in the Linux packages. A `.deb` opened in GNOME Software, Ubuntu's App
  Center or Discover now shows the homepage and a full description, and GNOME Software the MIT
  license; none of them shows a package's icon before it's installed. Once installed, GitBolt
  has AppStream metadata (`dev.gitbolt.desktop`: description, license, links, screenshot and
  release history), icons from 32 px to 512 px, and a Debian machine-readable `copyright` file.
  The Arch package lists the licenses of the code it bundles, not only MIT.

### Changed

- **Push tags with branches** is on by default: a push also sends the annotated tags on the pushed
  commits that the remote lacks (`--follow-tags`), so a release's tag goes out with its commit.
  A settings file that already has it off keeps it off.

### Fixed

- A repeat request GitHub answered with "not modified" failed ("gzip decompression failed"): GitHub
  labels those empty answers as gzipped. It affected the update check and GitHub MR/PR polling.
- In the rendered Markdown diff, an edited heading (`## Windows (in progress)` → `## Windows`) or
  short block showed as removed and added; it now shows as one change, its words diffed.
- A GitLab thread's own system note ("changed this line in version 3 of the diff") showed at the
  bottom of the MR's timeline; it now shows inside its thread.
- GitLab images that an older build had failed to load stayed missing for a day (its "not found" was
  remembered); images are now asked for again. An upload's Open in browser uses GitLab's
  `/-/project/<id>/uploads/…` address, the one GitLab 17 and later serve.

## [0.2.0] - 2026-10-07

### Added

- Comment actions in the MR/PR view, at the right of each comment's header (shown on hover or
  focus):
  - **Add reaction** (a smiley): GitHub's eight reactions; on GitLab the common ones and a search
    of every emoji. Reactions show under the comment as pills ("👍 3"), yours highlighted; a click
    toggles yours at once (put back if the forge refuses), and hovering one says who reacted.
  - **⋮**: Edit and Delete on your own comments (Edit turns the comment into its Markdown box;
    Delete arms in place first), Copy link, and Quote reply.
  - Right-clicking a comment's date offers Copy link and Open in browser; hovering any relative
    date in the view shows the full date and time, in your date format, with the time zone.
- Resolve and unresolve threads (GitLab's resolvable discussions, GitHub's review threads) with the
  circled check on a thread's first comment: green once resolved, naming who resolved it. A
  resolved thread folds its replies under a row saying how many and who replied last; the row
  unfolds any thread, and your choice is kept for the session.
- Emoji autocomplete in the Markdown boxes (comments, replies, descriptions): type `:` and two letters (`:thu`) for a popup at the caret; ↑/↓ choose, Enter or Tab inserts the `:shortcode:`, Esc closes it. It stays quiet in URLs, times and code. `@` offers people the same way (the MR's own first, then the forge's search) and inserts `@username`.
- Keyboard shortcuts for the everyday actions, each also in the command palette:
  - staging: stage or unstage the open file (Ctrl+Shift+S), the hunk or selected lines at the
    diff's cursor (Ctrl+Shift+D); Stage all and Unstage all in the palette;
  - Commit (Ctrl+Enter) from the file list or the diff, not only from the message;
  - Fetch all (Ctrl+L), Pull (Ctrl+Shift+L), Push (Ctrl+Shift+K), a new branch (Ctrl+Shift+N),
    Stash (Ctrl+Alt+S) and Pop (Ctrl+Alt+P);
  - the diff: Hunk, Inline and Split (Ctrl+Shift+1, 2, 3), Source or Rendered for Markdown
    (Ctrl+Shift+V), the next and previous file (F8, Shift+F8), File History (Ctrl+Shift+H)
    and Blame (Ctrl+Shift+B);
  - the keyboard to the sidebar, the graph, the file list or the diff (Alt+1 to Alt+4), and a
    tab by its place (Ctrl+1 to Ctrl+8, Ctrl+9 for the last);
  - on an open MR/PR: Approve (Ctrl+Shift+A), Merge (Ctrl+Shift+M) and Open in browser
    (Ctrl+Shift+O). Approve and Merge still ask first.

- Change an MR/PR's reviewers and assignees from its view: + Add (the same people search as
  Create) and × apply at once, and a change the forge refuses is put back with the reason. On
  GitHub, a reviewer who already reviewed stays: GitHub keeps a submitted review.
- Right-clicking empty space in the tab bar opens a menu: Reopen the last closed tab (Ctrl+Shift+T), Open repository, Clone.
- Auto-merge in the MR/PR view, as GitLab's merge widget has it: while the pipeline or checks
  run, the button is **Set to auto-merge** ("Merge when all checks pass"), with the chosen
  method, squash and delete-source-branch options. Once set, the box says who set it, with
  **Cancel auto-merge**; a failed pipeline says it won't merge. On GitLab it's the merge's
  `auto_merge` (and the older `merge_when_pipeline_succeeds`); on GitHub, GraphQL's auto-merge,
  and a repository that doesn't allow it says so. The sidebar's MR/PR rows show a small mark.
- **Compare** on the MR/PR view's branch card: an icon at the right end of the commits bar that
  shows the MR's changes as a compare in the graph (its merge base, then its head), with the
  compare's files open, so the diff matches the forge's Changes. A head that isn't in the
  repository yet is fetched first (only the MR's or PR's own ref, from the target's remote).
- A review composer: **Review…** in the Approvals card opens Comment, Approve or Request changes
  with a message (optional to approve), as GitHub's review dialog. On GitHub it's one review; on
  GitLab, Request changes also sets your reviewer state to Changes requested where the server
  supports it. Approve still works in one click (armed in place).
- **Subscribe / Unsubscribe** in the MR/PR view's ⋯ menu: the forge's notifications for it.
- Reviewer and assignee limits: on a GitLab project that allows one reviewer or assignee
  (GitLab Free), the card's + swaps the person instead of adding one, in the view and in Create;
  GitHub's 10 assignees are a cap. If the forge drops someone anyway, a toast says who it kept.
- A pencil in the Labels card's corner opens label editing.
- An image viewer: click an image in rendered Markdown (comments, descriptions, previews) to see
  it over the app at 100% (or fitted), zoom with the wheel around the pointer, pan by dragging or
  with the arrow keys; Fit, 100%, Copy image and Open in browser in its toolbar; Esc closes it.
- Videos in GitLab comments play inline and in the viewer. A format the app can't play (H.264 or
  HEVC MP4s) says so, with Open in browser and Open with default app.
- A diff note's `file:line` link opens the diff at that line, centred, with the cursor on it; a
  multi-line note shows `file:100-105` and selects its lines.

- The Debug modal's **Requests** tab: every request the UI makes to the core (graph, file
  contents, commit details, forge calls…) with its duration and outcome, and the git commands it
  ran, a click away in the Commands tab. Slow only and Failed only filters.
- The Commands tab's **Hide reads** (on by default) hides the frequent read-only commands
  (status, diff, log…), keeping the actions, failed commands and the one an error points at.
- A Keyboard shortcuts button in the status bar, left of the git version.
- Every popup trigger toggles: pressing a menu's or picker's button again closes it, and that
  click does nothing else.

### Changed

- The MR/PR view's threads: the first comment's author is on the timeline and its text fills the
  card; replies are compact, a small avatar in their header. Timeline icons sit centred on their
  event's first line, and the date follows the text without a "·". Expanded replies show only
  "Collapse replies" (the count and last reply are the folded row's). A comment on a file leads
  with its author and date, the file link under them. A comment's date underlines on hover and
  opens its Copy link / Open in browser menu on click. The discussion shows a spinner while it
  loads.
- A push refreshes its MR/PR at once, and again a few seconds later, so the new pipeline and
  mergeability show without waiting for the next poll.
- The Keyboard Shortcuts panel (Ctrl+/) lists every shortcut, including the ones that only work
  in a context (with a file open, on an MR/PR), and groups them as Staging, Diff, File history
  and Merge request. Next and Previous change are in the palette too.
- The merge box: Delete source branch, then Squash commits, as on GitLab. The merge method is
  the Merge button's tooltip instead of a line of its own; on GitHub it's chosen in the button's
  dropdown. The status icon is centred on its title line.
- The MR/PR view's Reviewers, Assignees and Labels are cards beside each other, like Pipeline,
  Approvals and Conflicts, with their + in the header; the cards' values are centred, and the
  review buttons look like buttons (Approved stays pressed, in green).
- The branch card's commit bar toggles the commit list from anywhere on it (but Compare, at its
  right end).
- Merges use the forge's own commit messages: the merge box has no message fields.
- A card button that opens something (Review…, a people card's +, the Labels pencil) shows a
  small caret.
- When the MR/PR view's status line wraps (a long name, a narrow dock), Check out, Edit and ⋯
  stay at its right edge, and a narrow card's name gives way to its buttons.

- Fewer git processes: worktrees, the sidebar's refs and ahead/behind counts are read in
  process; a file that keeps changing (a growing log) refreshes at most every 2 s, and a
  worktree you aren't viewing at most every 5 s, counts only. A busy linked worktree went from
  about 130 git processes in 10 s to 3; a fetch from 7 to 1.
- Worktree diffs compare what git would store (autocrlf, `.gitattributes` eol and text, ident,
  working-tree encoding, filter drivers), so a CRLF file no longer reads as every line changed
  in the rendered Markdown diff, and Open in lands on the changed line.
- Diffs open centred on their first change, and Next/Previous change go from what's on screen.
- Blame or History from Diff View opens File History on Changes; from File View, on the file.
- Context menus keep a Local or Remote button that can't apply, disabled with the reason (Delete
  on the checked-out branch), and hovering a row lights the button it runs.
- Confirm popovers keep Cancel and the answer on one row; a destructive one started from the
  keyboard focuses Cancel.
- The bell moved to the top bar, left of Settings.
- The MR/PR hover card: the state chip leads the title (in place of its icon), the branches on
  their own line, and
  only what needs a look (no "No reviews yet" or "No conflicts").
- Sidebar MR/PR rows show a coloured state icon (green open, grey draft).
- Edit mode in the MR/PR view puts the form first (title, description, then reviewers,
  assignees and labels) with full-size Cancel / Save.
- A file opened over the floating MR/PR panel shows on top of it, and the panel's shadow falls
  only to its right. The panel's scrollbar no longer shifts its content.
- Reopening the MR/PR that's open keeps its view; its commit and line counts show at once.
- Compare loads older history instead of fetching when the MR's commits are already local.
- Mermaid 12 (the ELK layout).
- A commit's branch chips: the checked-out branch, then a branch with its remote at the same
  commit (`main` with `origin/main`), then local-only branches, then one checked out in another
  worktree; then remote-only branches and tags.

### Fixed

- After Merge on GitLab, an MR showed as Closed for a while: GitLab's `locked` (it's merging)
  is now **Merging…**, with a spinner, and the view polls quickly until it's merged.
- An armed button's "Click again to …" label no longer grows past the edge of its panel (the
  merge box's Merge, over the graph): it grows toward the side with room.
- Word wrap works on the left side of a split diff after it was inline.
- At an interactive rebase's Edit stop, the commit box could show the parent commit's message.
- A sidebar MR/PR's hover card no longer runs off the bottom of the window when its details
  arrive and it grows, and the status bar no longer covers it.
- A click in the inline branch or tag name input could close it.
- Images uploaded to GitLab comments didn't load (GitLab sends them as generic files), and
  `{width=900 height=575}` after one showed as text; it now sizes the image. A broken image says
  why when hovered.
- A push from the "Push to" panel (a branch without an upstream yet) that the remote rejected
  offered only Pull: it now offers Force push too, with the lease, to the target it was sent to.
- A failed fetch over ssh showed OpenSSH's "connection is not using a post-quantum key exchange"
  warning instead of git's error.

## [0.1.0] - 2026-10-06

The first release, for Linux.

### Added

#### Graph

- A canvas-drawn, virtualized commit graph with lanes, branch and tag chips, author avatars,
  stash nodes, and the working tree's changes (WIP) as the top row.
- A pinned trunk lane. By default it's your local counterpart of the upstream's default branch,
  and it is fork-aware.
- One chip per branch across remotes, hover cards, and branch-hover highlighting.
- Resizable columns with a smart fit, and a committer date column with a choice of date formats.
- Compare two commits, with swap. Multi-select with Ctrl+click and Shift ranges.
- Find (Ctrl+F).

#### Repositories and the app

- Tabs for several repositories and their worktrees, and an Open Repository screen with clone.
- One running instance: launching GitBolt again opens the folder in the running window.
- A toolbar, a status bar, and a sidebar with branches, remotes, tags, stashes, worktrees and
  MRs/PRs. The sidebar has a filter, a tree view and resizable panels.
- A command palette (Ctrl+P), Settings (Ctrl+,), a keyboard shortcuts panel (Ctrl+/), and
  back/forward navigation (mouse buttons, Alt+Left/Right).
- Profiles. Each has its own tabs, forge accounts and an optional extra git config file.
- Ten themes, dark and light, with per-lane colour overrides, density presets and app zoom.
- The window reopens where it was.
- An Activity log of git commands and their output, including hook output.

#### Staging and commits

- Stage and unstage files, hunks and lines. Discard changes.
- Commit, amend, and edit the last commit's message. The commit box shows the author identity
  and keeps a draft per worktree.
- Undo and redo for most operations. An Undo dropdown can undo an older action out of order when
  nothing later depends on it.
- Autostash, and Remove stale lock for a leftover `index.lock`.
- English (US) spell check in the commit message and the MR/PR text fields, with suggestions
  on right-click. The dictionary ships with the app, so it works offline.

#### Branches, sync and history tools

- Branches: create, rename, set the upstream, delete (local and remote), check out and reset.
  Worktrees too.
- Stashes: push, apply, pop and drop.
- Fetch, pull and push, plus a background fetch on a schedule.
  - After a rewrite, Push force-pushes with a lease.
  - "Push tags with branches" is optional.
  - Add a remote, fetch a single remote, and remove a remote (undoable).
- Merge and rebase, with a conflict banner and a three-way merge tool that has a conflict
  minimap.
- A visual interactive rebase editor, with conflict prediction, pause, and an Edit stop.
- Cherry-pick and revert, each with a no-commit variant. Tags: create, delete and push.
- File history with each version's diff, blame, and restore a file from a commit.
- Stacked branches: detection, Push stack, and Rebase stack onto its base.
- Commit signature verification.

#### Diffs and files

- A Monaco-based diff viewer with Shiki highlighting. It has inline, split and hunk modes,
  word-level changes and sticky scroll.
- Image diffs: side by side, swipe, onion skin and difference, with zoom and pan.
- Binary files shown as hex.
- File View: rendered or source, an editable working-tree file, and Create file.
- "Open in…" your editor or file manager, including old versions of a file.

#### Markdown

- Rendered Markdown in MR/PR descriptions and comments, and in File View, with GitHub-like
  styles, code blocks with Copy, and Mermaid diagrams.
- A Write/Preview editor for replies, edits and new MRs/PRs.
- Rendered Markdown diffs, inline or side by side, with word-level changes and an overview
  ruler.
- Images from hosts other than the forge's load only after a click.

#### Pull requests and merge requests (GitHub and GitLab)

- Forge accounts with personal access tokens (GitHub classic and fine-grained tokens, GitLab
  tokens), kept in the system keyring.
- MR/PR badges on branch chips, an MR/PR section in the sidebar, and hover cards.
- An MR/PR view docked beside the graph.
  - Reply, approve, request changes, edit, and mark as draft.
  - Merge, and check out (adding the fork's remote first).
  - Pipeline status and an activity timeline.
- A Create MR/PR panel with templates, people and label pickers, and drafts.
- Stacked MRs/PRs: a stack table in descriptions, retargeting, and an after-merge flow.
- Avatars from your forge accounts and from Gravatar. Each source can be turned off.
- MR/PR data is cached across restarts. Polling is paced by the forges' rate limits.

#### Packaging

- A `.deb` package and an Arch Linux package, both with Chromium's setuid sandbox helper.
- Daily, redacted, size-capped log files.
