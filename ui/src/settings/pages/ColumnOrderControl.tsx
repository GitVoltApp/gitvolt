import { GripVertical } from 'lucide-react';
import { useRef } from 'react';
import { useAppState } from '../../app/state';
import { itemName } from '../../graph/columnMenu';
import { itemsOf, moveItem, readOrder, savedOrder } from '../../graph/columnOrder';
import { useSortableKeys } from '../../presets/settings/sortableKeys';
import { useSortable } from '../../ui/sortable/useSortable';
import { useSettingValue } from '../bindings';
import { settingDef, type SettingsCtx } from '../registry';

/** Settings › Graph › Column order: the graph's columns as rows, left to right from the top. Drag one, or
 * Alt+↑/↓ on its grip. */
export function ColumnOrderControl({ ctx }: { ctx: SettingsCtx }) {
  const [saved, set] = useSettingValue<string[]>(settingDef('columnOrder')!, ctx);
  const dateTime = useAppState((s) => s.settings.dateColumnTime);
  const list = useRef<HTMLDivElement>(null);
  const order = readOrder(saved);
  const names = itemsOf(order).map((item) => itemName(item, dateTime));
  const sortable = useSortable({ count: names.length, axis: 'y', onMove: (from, to) => set(savedOrder(moveItem(order, from, to))), label: (i) => names[i] ?? '' });
  useSortableKeys(list, sortable);
  return (
    <div ref={list} role="list" aria-labelledby="label-columnOrder" className="column-order" {...sortable.containerProps}>
      {itemsOf(order).map((item, i) => (
        <div key={item} role="listitem" className="column-order-row" {...sortable.itemProps(i)}>
          <button type="button" id={i === 0 ? 'input-columnOrder' : undefined} className="icon-button column-order-grip" aria-label={`Reorder ${names[i]}`} {...sortable.handleProps(i)}><GripVertical size={14} aria-hidden /></button>
          <span className="column-order-name">{names[i]}</span>
        </div>
      ))}
      <span className="visually-hidden" aria-live="polite">{sortable.liveText}</span>
    </div>
  );
}
