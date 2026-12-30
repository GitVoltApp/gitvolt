import { create } from 'zustand';

/**
 * What the Open tab `tab` was opened for (`file.clone`, `file.openRemote`): its page starts on Repositories, where both
 * are, whichever view was chosen last. Clone's URL field takes the focus too (`CloneForm`).
 */
export const useOpenUi = create<{ asked: { tab: string; form: 'clone' | 'remote' } | null; ask(tab: string, form: 'clone' | 'remote'): void; consume(): void }>((set) => ({
  asked: null,
  ask: (tab, form) => set({ asked: { tab, form } }),
  consume: () => set({ asked: null }),
}));
