import {
  AppWindow, ArrowLeft, ArrowRight, ArrowRightToLine, Check, CircleAlert, Clock, Flag, Code, Columns3, Copy, Download, ExternalLink, Eye, EyeOff, FileCode, FileDiff, FileText, FolderGit2, FolderOpen, FolderPlus, CopyPlus, Globe, MousePointerClick,
  GitBranch, GitCommitHorizontal, GitCompare, GitGraph, GitPullRequest, Hash, LoaderCircle, MessageSquare, Pencil, RotateCcw, Server, Settings, SquareArrowOutUpRight, SquareX, Tag, Workflow, X,
} from 'lucide-react';

/** One icon per action type, shared by every menu, so the same action always
 * looks the same. Features add theirs here. */
export const ICONS = {
  /** The chosen main remote (checked) and the unchosen one. */
  check: Check,
  /** A time (the graph's Date column shows commit or author time). */
  time: Clock,
  mainRemote: Flag,
  copy: Copy,
  sha: Hash,
  message: MessageSquare,
  forge: ExternalLink,
  /** Opening a URL in the browser (the forge row's Open variant). */
  browser: SquareArrowOutUpRight,
  branch: GitBranch,
  commit: GitCommitHorizontal,
  tag: Tag,
  mr: GitPullRequest,
  /** A commit's pipeline or checks. */
  pipeline: Workflow,
  compare: GitCompare,
  /** Select a commit in the graph. */
  graph: GitGraph,
  editor: Code,
  /** An "Open in…" editor entry. */
  editorApp: FileCode,
  reveal: FolderOpen,
  /** The system's "Open With" chooser ("Other…"). */
  openWith: AppWindow,
  /** "Open in default app": what a double click on the file does. */
  defaultApp: MousePointerClick,
  /** The same for an HTML file: "Open in browser". */
  webPage: Globe,
  diff: FileDiff,
  file: FileText,
  rename: Pencil,
  close: X,
  closeOthers: SquareX,
  closeRight: ArrowRightToLine,
  reopen: RotateCcw,
  openRepo: FolderPlus,
  clone: CopyPlus,
  openRemote: Server,
  repo: FolderGit2,
  columns: Columns3,
  moveLeft: ArrowLeft,
  moveRight: ArrowRight,
  /** Back to a default. */
  reset: RotateCcw,
  show: Eye,
  hide: EyeOff,
  fetch: Download,
  settings: Settings,
  /** A row standing in for content that's still loading. */
  loading: LoaderCircle,
  /** A row standing in for content that failed to load. */
  error: CircleAlert,
} as const;
