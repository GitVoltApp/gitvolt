import { useCallback, useEffect, useRef, useState } from 'react';
import { useAppState } from '../app/state';
import { newGroupId } from '../app/tabGroups';
import { InlineNameInput, type NamedBy } from '../ui/InlineNameInput';
import type { Named } from './groupMenu';
import { addRepoGroup, renameRepoGroup } from './groupModel';

/**
 * A group named in place, one at a time: the box in its row, for a new one a row where it will be. As a tab's Rename,
 * Enter keeps the name, Esc drops it, and leaving the box keeps it, unless there's none; `reset` changing (another page,
 * another profile) drops it. `onNamed` has the group made or renamed, or null, and what ended it.
 */
export function useNaming(reset: string, onNamed: (id: string | null, by: NamedBy) => void) {
  const [naming, setNaming] = useState<Named | null>(null);
  useEffect(() => () => setNaming(null), [reset]);
  // A press on the tree waits for its click: the rows move once the box is gone, and it must be on the row that was pressed.
  const pressed = useRef(false);
  const waiting = useRef<(() => void) | null>(null);
  const onPress = useCallback(() => {
    pressed.current = true;
    const release = () => {
      window.removeEventListener('pointerup', release);
      window.removeEventListener('pointercancel', release);
      pressed.current = false;
      const end = waiting.current;
      waiting.current = null;
      if (end) setTimeout(end);
    };
    window.addEventListener('pointerup', release);
    window.addEventListener('pointercancel', release);
  }, []);

  const box = (what: Named, name = '') => (
    <InlineNameInput
      label="Group name" placeholder="Group name" className="open-group-name" initial={name} required
      onDone={(value, by) => {
        const end = () => {
          let id: string | null = null;
          if (value !== null) {
            id = 'id' in what ? what.id : newGroupId();
            const [to, group] = [value.trim(), id];
            if (to !== name) useAppState.getState().updateProfile((p) => ('id' in what ? renameRepoGroup(p, group, to) : addRepoGroup(p, to, what.parent, undefined, group)));
          }
          setNaming((now) => (now === what ? null : now));
          onNamed(id, by);
        };
        if (by === 'blur' && pressed.current) waiting.current = end;
        else end();
      }}
    />
  );
  return { naming, start: setNaming, onPress: naming ? onPress : undefined, box };
}
