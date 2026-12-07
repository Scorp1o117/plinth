// The folder the proof and screenshot scripts use for scratch output, test libraries and prepared engine or model folders.
//
// Default: the folder that holds this checkout (the maintainers keep every worktree side by side in one workspace folder, with
// `tmp`, the test libraries and the engine scan folders next to them). Set PLINTH_WORK to use another folder.
// Output normally goes to `<WORK>/tmp`; PLINTH_PROOF_DIR (where a script reads it) overrides that.
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
// tools -> plinth-desktop -> crates -> <checkout> -> its parent
export const WORK = (process.env.PLINTH_WORK || resolve(here, '../../../..')).replaceAll('\\', '/');
export const WORK_WIN = WORK.replaceAll('/', '\\');
