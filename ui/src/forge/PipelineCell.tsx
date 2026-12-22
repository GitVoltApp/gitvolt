import type { CommitPipeline } from '../api/gen/CommitPipeline';
import type { ForgeKind } from '../api/gen/ForgeKind';
import { HoverTooltip } from '../ui/HoverTooltip';
import { PipelineIcon } from './MrIcons';
import { commitPipelineText } from './mrText';
import { visit } from './visit';

/** A row's pipeline in the graph's Pipeline status column: the MR/PR list's icon, which opens the
 * pipeline on its forge (with Ctrl or ⌘ held too). A press on it doesn't select the row. */
export function CommitPipelineIcon({ kind, pipeline }: { kind: ForgeKind; pipeline: CommitPipeline }) {
  const url = pipeline.webUrl;
  const icon = <PipelineIcon pipeline={pipeline} size={14} />;
  const text = () => commitPipelineText(kind, pipeline);
  if (!url) return <HoverTooltip content={text}><span className="pipeline-mark" role="img" aria-label={text()}>{icon}</span></HoverTooltip>;
  return (
    <HoverTooltip content={text}>
      <button type="button" tabIndex={-1} role="link" className="pipeline-mark" aria-label={text()} onMouseDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()} onClick={() => visit(url)}>{icon}</button>
    </HoverTooltip>
  );
}
