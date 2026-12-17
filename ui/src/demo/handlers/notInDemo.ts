// The methods a browser can't run: each says what the visitor tried, and changes
// nothing.
import type { NotInDemoMethod } from '../coverage';
import { notInDemo } from '../engine/errors';

const WHAT: Record<NotInDemoMethod, string> = {
  logsDir: 'log files',
  openLogsFolder: 'log files',
  forgeOpenVideo: 'opening videos in another app',
  openUrl: 'opening links',
  openIn: 'opening files in other apps',
  openFolder: 'opening folders in other apps',
  createProfile: 'profiles',
  switchProfile: 'profiles',
  deleteProfile: 'profiles',
  authAnswer: 'credentials',
  authUseSsh: 'credentials',
  switchRemoteToSsh: 'SSH remotes',
  switchRemoteBack: 'SSH remotes',
  submoduleUpdate: 'updating submodules',
  submoduleSync: 'syncing submodules',
  submoduleAdd: 'adding submodules',
  submoduleRemove: 'removing submodules',
  clone: 'cloning',
  pickFolder: 'folders on your disk',
  saveExport: 'saving files to your disk',
  testWrite: 'test writes',
  removeIndexLock: 'index locks',
  lfsFetch: 'Git LFS downloads',
  lfsPull: 'Git LFS downloads',
  lfsDownload: 'Git LFS downloads',
  lfsTrack: 'Git LFS tracking',
  lfsUntrack: 'Git LFS tracking',
  gitflowInit: 'git flow',
  gitflowFinish: 'git flow',
  gitflowFinishedTag: 'git flow',
  addForgeAccount: 'forge accounts',
  removeForgeAccount: 'forge accounts',
  forgeTokenPage: 'forge accounts',
  detectForge: 'forge accounts',
  setProxyPassword: 'proxy settings',
  updateDownload: 'updates',
  updateInstall: 'updates',
  updateRestart: 'updates',
  relaunchApp: 'restarting GitVolt',
  forgeFacts: 'repositories on other machines',
  listFolders: 'repositories on other machines',
};

export const notInDemoHandlers = Object.fromEntries(
  (Object.keys(WHAT) as NotInDemoMethod[]).map((m) => [m, async () => notInDemo(WHAT[m])]),
) as Record<NotInDemoMethod, () => Promise<never>>;
