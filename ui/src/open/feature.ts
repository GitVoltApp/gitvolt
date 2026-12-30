import { registerTabSlot } from '../app/slots';
import { offGroupsPicker } from './GroupsPicker';
import { OpenRepoScreen } from './OpenRepoScreen';

/** The Open Repository screen, the whole page of an Open tab (`openTab` slot), and its list of a repository's groups. */
const offs = [registerTabSlot('openTab', 'open.screen', OpenRepoScreen), offGroupsPicker];
import.meta.hot?.dispose(() => offs.forEach((off) => off()));
