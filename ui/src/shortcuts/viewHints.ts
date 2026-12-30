import { registerKeyHints, type KeyHint } from './hints';

/**
 * Hints for the view-local keys: handlers in a component's own onKeyDown (they need focus in that
 * view), so no registry sees them; and those of lazily loaded features, so the panel lists every
 * key from the start. Each hint names its `source` file; `hints.test.ts` fails when a file with a
 * key handler is neither named here (or at a registration site) nor exempt there.
 */
const h = (id: string, section: string, label: string, keys: string[], source: string, context?: string): KeyHint => ({ id, section, label, keys, source, context });

registerKeyHints([
  // Graph (graph/GraphView.tsx)
  h('graph.move', 'Graph', 'Select previous / next commit', ['Up', 'Down'], 'graph/GraphView.tsx', '(when the graph has focus)'),
  h('graph.page', 'Graph', 'Page up / down', ['PageUp', 'PageDown'], 'graph/GraphView.tsx', '(when the graph has focus)'),
  h('graph.ends', 'Graph', 'First / last commit', ['Home', 'End'], 'graph/GraphView.tsx', '(when the graph has focus)'),
  h('graph.range', 'Graph', 'Extend the selection', ['Shift+Up', 'Shift+Down'], 'graph/GraphView.tsx', '(when the graph has focus)'),
  h('graph.open', 'Graph', 'Open the selected commit\'s first changed file', ['Right', 'Enter'], 'repo/RepoView.tsx', '(when the graph has focus)'),
  h('graph.menu', 'Graph', 'Context menu', ['Shift+F10', 'Menu'], 'graph/GraphView.tsx', '(when the graph has focus)'),
  h('graph.draft', 'Graph', 'Leave the WIP summary box', ['Esc', 'Enter'], 'graph/WipSummary.tsx', '(when in the WIP summary input)'),
  // File list (files/FileList.tsx)
  h('files.move', 'File list', 'Previous / next file', ['Up', 'Down'], 'files/FileList.tsx', '(when the file list has focus)'),
  h('files.page', 'File list', 'Page up / down', ['PageUp', 'PageDown'], 'files/FileList.tsx', '(when the file list has focus)'),
  h('files.ends', 'File list', 'First / last file', ['Home', 'End'], 'files/FileList.tsx', '(when the file list has focus)'),
  h('files.expand', 'File list', 'Expand folder, or open the file', ['Right'], 'files/FileList.tsx', '(when the file list has focus)'),
  h('files.collapse', 'File list', 'Collapse folder, or close the diff', ['Left'], 'files/FileList.tsx', '(when the file list has focus)'),
  h('files.toggle', 'File list', 'Open or close the file, toggle a folder', ['Enter', 'Space'], 'files/FileList.tsx', '(when the file list has focus)'),
  h('files.menu', 'File list', 'Context menu', ['Shift+F10', 'Menu'], 'files/FileList.tsx', '(when the file list has focus)'),
  h('files.filter', 'File list', 'Close the file filter', ['Esc'], 'details/WipSections.tsx', '(when in the filter input)'),
  h('files.filterLeave', 'File list', 'Clear the file filter', ['Esc'], 'files/FilesFilter.tsx', '(when in the filter input)'),
  h('files.create', 'File list', 'Create the file / cancel', ['Enter', 'Esc'], 'files/CreateFileInput.tsx', '(when naming a new file)'),
  // Staging undo (stage/feature.ts)
  h('stage.undo', 'Staging', 'Undo the last staging action', ['Mod+Z'], 'stage/feature.ts', '(when in the diff view or WIP file list)'),
  h('stage.redo', 'Staging', 'Redo the staging action', ['Mod+Shift+Z'], 'stage/feature.ts', '(when in the diff view or WIP file list)'),
  // Sidebar (sidebar/SidebarPanel.tsx, sidebar/Sidebar.tsx)
  h('sb.move', 'Sidebar', 'Previous / next row', ['Up', 'Down'], 'sidebar/SidebarPanel.tsx', '(when the sidebar has focus)'),
  h('sb.ends', 'Sidebar', 'First / last row', ['Home', 'End'], 'sidebar/SidebarPanel.tsx', '(when the sidebar has focus)'),
  h('sb.open', 'Sidebar', 'Activate the row', ['Enter', 'Space'], 'sidebar/SidebarPanel.tsx', '(when the sidebar has focus)'),
  h('sb.expand', 'Sidebar', 'Expand / collapse a group', ['Right', 'Left'], 'sidebar/SidebarPanel.tsx', '(when the sidebar has focus)'),
  h('sb.hide', 'Sidebar', 'Hide or show the branch or folder in the graph', ['H'], 'sidebar/SidebarPanel.tsx', '(when the sidebar has focus)'),
  h('sb.pick', 'Sidebar', 'Select or unselect the branch or folder', ['Mod+Click', 'Mod+Space'], 'sidebar/SidebarPanel.tsx', '(in a branch panel)'),
  h('sb.range', 'Sidebar', 'Select the branches and folders in between', ['Shift+Click', 'Shift+Up', 'Shift+Down'], 'sidebar/SidebarPanel.tsx', '(in a branch panel)'),
  h('sb.delete', 'Sidebar', 'Delete the selected branches…', ['Delete', 'Backspace'], 'sidebar/SidebarPanel.tsx', '(with branches selected)'),
  h('sb.unpick', 'Sidebar', 'Clear the branch selection', ['Esc'], 'repo/escape.ts', '(with branches selected)'),
  h('sb.filter', 'Sidebar', 'Clear the filter / move into the list', ['Esc', 'Down'], 'sidebar/Sidebar.tsx', '(when in the sidebar filter)'),
  h('sb.resize', 'Sidebar', 'Reset the width', ['Enter'], 'sidebar/Sidebar.tsx', '(when the resize handle has focus)'),
  // The Open Repository screen's groups (open/RepoGroups.tsx)
  h('groups.move', 'Open repository', 'Previous / next row', ['Up', 'Down'], 'open/RepoGroups.tsx', '(when the groups have focus)'),
  h('groups.ends', 'Open repository', 'First / last row', ['Home', 'End'], 'open/RepoGroups.tsx', '(when the groups have focus)'),
  h('groups.open', 'Open repository', 'Open the repository, or fold the group', ['Enter', 'Space'], 'open/RepoGroups.tsx', '(when the groups have focus)'),
  h('groups.expand', 'Open repository', 'Expand the group, or go into it', ['Right'], 'open/RepoGroups.tsx', '(when the groups have focus)'),
  h('groups.collapse', 'Open repository', 'Collapse the group, or go to the one it\'s in', ['Left'], 'open/RepoGroups.tsx', '(when the groups have focus)'),
  h('groups.menu', 'Open repository', 'Context menu', ['Shift+F10', 'Menu'], 'open/RepoGroups.tsx', '(when the groups have focus)'),
  // Find (find/FindBox.tsx)
  h('find.next', 'Find', 'Next match', ['Enter', 'Down'], 'find/FindBox.tsx', '(when in the find box)'),
  h('find.prev', 'Find', 'Previous match', ['Shift+Enter', 'Up'], 'find/FindBox.tsx', '(when in the find box)'),
  h('find.close', 'Find', 'Close find', ['Esc'], 'find/FindBox.tsx', '(when in the find box)'),
  // Palette (palette/Palette.tsx)
  h('pal.move', 'Command palette', 'Previous / next result', ['Up', 'Down'], 'palette/Palette.tsx', '(when the palette is open)'),
  h('pal.run', 'Command palette', 'Run the result', ['Enter'], 'palette/Palette.tsx', '(when the palette is open)'),
  h('pal.close', 'Command palette', 'Close', ['Esc'], 'app/modalKeys.ts', '(when the palette is open)'),
  // Merge tool (conflicts/MergeTool.tsx)
  h('merge.step', 'Merge tool', 'Next / previous conflict', ['F7', 'Shift+F7'], 'conflicts/MergeTool.tsx'),
  h('merge.save', 'Merge tool', 'Save the result', ['Mod+S'], 'conflicts/MergeTool.tsx'),
  h('merge.toggle', 'Merge tool', 'Toggle the conflict at the cursor', ['Space'], 'conflicts/MergeTool.tsx', '(when the cursor is in a conflict)'),
  // Tabs (tabs/TabBar.tsx)
  h('tabs.rename', 'Navigation', 'Commit / cancel a tab rename', ['Enter', 'Esc'], 'tabs/TabBar.tsx', '(when renaming a tab)'),
  h('tabs.activate', 'Navigation', 'Activate the focused tab', ['Enter', 'Space'], 'tabs/TabBar.tsx', '(when a tab has focus)'),
  h('tabs.groupToggle', 'Navigation', 'Collapse / expand the tab group', ['Enter', 'Space'], 'tabs/GroupChip.tsx', '(when a group chip has focus)'),
  h('tabs.groupMenu', 'Navigation', 'Tab group menu (colour, name, actions)', ['Shift+F10', 'Menu'], 'tabs/GroupMenu.tsx', '(when a group chip has focus)'),
  h('tabs.groupList', 'Navigation', 'List the group\'s tabs; move, switch, close', ['Down', 'Up', 'Enter', 'Esc'], 'tabs/GroupChip.tsx', '(when a group chip has focus)'),
  // Dialogs and menus (app/modalKeys.ts, menu/ContextMenu.tsx, ui/Select.tsx)
  h('dlg.close', 'Dialogs and menus', 'Close the dialog / menu', ['Esc'], 'app/modalKeys.ts'),
  h('menu.move', 'Dialogs and menus', 'Move in a menu', ['Up', 'Down', 'Left', 'Right', 'Home', 'End', 'Enter'], 'menu/ContextMenu.tsx', '(when a menu is open)'),
  // Image diff (image/ImageDiff.tsx)
  h('img.swipe', 'Diff', 'Move the swipe handle', ['Left', 'Right'], 'image/ImageDiff.tsx', '(when the swipe handle has focus)'),
  h('diff.save', 'Diff', 'Save the working copy', ['Mod+S'], 'diff/DiffPanel.tsx', '(when editing a file)'),
  // Declared here, not beside their handlers: those modules load lazily (the Markdown editor, the
  // MR/PR view and review, the image viewer, the text-size keys), and the panel lists every key
  // from the start. `source` still names the handler's file.
  { id: 'key.textSizeIn', section: 'Diff', label: 'Larger text (over code: the code; over rendered Markdown: the reading text; also Ctrl+wheel)', keys: ['Mod+='], source: 'diff/fontZoom.ts' },
  { id: 'key.textSizeOut', section: 'Diff', label: 'Smaller text (over a file or diff)', keys: ['Mod+-'], source: 'diff/fontZoom.ts' },
  { id: 'key.textSizeReset', section: 'Diff', label: 'Reset the text size (over a file or diff)', keys: ['Mod+0'], source: 'diff/fontZoom.ts' },
  { id: 'key.stackCreate', section: 'Merge request', label: 'Create the stack of merge/pull requests', keys: ['Mod+Enter'], context: '(in the Create stack dialog)', source: 'forge/stack/CreateStackDialog.tsx' },
  { id: 'key.reviewAdd', section: 'Merge request', label: 'Add the comment to your review', keys: ['Mod+Enter'], context: '(when writing a comment in the diff)', source: 'diff/review/CommentBox.tsx' },
  { id: 'key.reviewCancel', section: 'Merge request', label: 'Cancel the comment (arms first when it has text)', keys: ['Esc'], context: '(when writing a comment in the diff)', source: 'diff/review/CommentBox.tsx' },
  { id: 'key.reviewDraftSave', section: 'Merge request', label: 'Save the edited pending comment', keys: ['Mod+Enter'], context: '(when editing a pending comment in the diff)', source: 'diff/review/DraftCard.tsx' },
  { id: 'key.reviewDraftCancel', section: 'Merge request', label: 'Leave the edit', keys: ['Esc'], context: '(when editing a pending comment in the diff)', source: 'diff/review/DraftCard.tsx' },
  { id: 'key.mrNoteSave', section: 'Merge request', label: 'Save the edited comment', keys: ['Mod+Enter'], context: '(when editing a comment)', source: 'forge/mrview/NoteActions.tsx' },
  { id: 'key.mrNoteCancel', section: 'Merge request', label: 'Cancel the edit, or close the reaction picker', keys: ['Esc'], context: '(when editing a comment or picking a reaction)', source: 'forge/mrview/NoteActions.tsx' },
  { id: 'key.mrReply', section: 'Merge request', label: 'Send the comment or reply', keys: ['Mod+Enter'], context: '(when writing a comment)', source: 'forge/mrview/ReplyBox.tsx' },
  { id: 'key.mrReplyResolve', section: 'Merge request', label: 'Reply and resolve the thread (or unresolve it)', keys: ['Mod+Shift+Enter'], context: '(when replying in a resolvable thread)', source: 'forge/mrview/ReplyBox.tsx' },
  { id: 'key.reviewCardLeave', section: 'Merge request', label: 'Leave the comment card for the diff', keys: ['Esc'], context: '(on a comment card in the diff)', source: 'diff/review/ActiveReview.tsx' },
  { id: 'key.reviewIconExpand', section: 'Merge request', label: 'Expand a collapsed thread', keys: ['Enter', 'Space'], context: "(on its avatar in the diff's gutter; F9 goes there)", source: 'diff/monaco/reviewZones.ts' },
  { id: 'key.reviewIconLeave', section: 'Merge request', label: 'Leave a collapsed thread for the diff', keys: ['Esc'], context: "(on its avatar in the diff's gutter)", source: 'diff/monaco/reviewZones.ts' },
  { id: 'key.renderedReviewCardLeave', section: 'Merge request', label: 'Leave the comment card for the rendered diff', keys: ['Esc'], context: '(on a comment card in the rendered Markdown diff)', source: 'diff/review/RenderedReview.tsx' },
  { id: 'key.mrCreate', section: 'Merge request', label: 'Create the merge/pull request', keys: ['Mod+Enter'], context: '(when writing the title or description)', source: 'forge/create/CreateMrFlyout.tsx' },
  { id: 'key.mrReview', section: 'Merge request', label: 'Submit the review (Comment, Approve or Request changes)', keys: ['Mod+Enter'], context: '(in the review composer)', source: 'forge/mrview/MrActions.tsx' },
  { id: 'lightbox.zoom', section: 'Image viewer', label: 'Zoom in / out', keys: ['+', '-'], context: '(or the mouse wheel)', source: 'lightbox/Lightbox.tsx' },
  { id: 'lightbox.fit', section: 'Image viewer', label: 'Fit to the window', keys: ['0'], source: 'lightbox/Lightbox.tsx' },
  { id: 'lightbox.actual', section: 'Image viewer', label: 'Actual size (100%)', keys: ['1'], source: 'lightbox/Lightbox.tsx' },
  { id: 'lightbox.pan', section: 'Image viewer', label: 'Pan a zoomed image', keys: ['Left', 'Right', 'Up', 'Down'], context: '(or drag it)', source: 'lightbox/Lightbox.tsx' },
  { id: 'lightbox.close', section: 'Image viewer', label: 'Close', keys: ['Esc'], source: 'lightbox/Lightbox.tsx' },
  { id: 'lightbox.open', section: 'Image viewer', label: 'View an image full size', keys: ['Enter'], context: '(when an image in a comment has focus; or click it)', source: 'markdown/MdImage.tsx' },
  { id: 'key.mdPreview', section: 'Markdown', label: 'Switch between Write and Preview', keys: ['Mod+Shift+P'], context: '(when writing a comment or description)', source: 'markdown/MarkdownField.tsx' },
]);
