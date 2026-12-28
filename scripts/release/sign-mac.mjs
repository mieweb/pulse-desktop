import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const entitlements = fileURLToPath(new URL('../../src-tauri/entitlements.plist', import.meta.url));

// Sign inside out. Re-signing the outer bundle alone leaves the Swift and Node helpers ad hoc.
export function signApp(app, identity) {
  const contents = join(app, 'Contents');
  const sign = (file, ...extra) => {
    const runtime = identity === '-' ? [] : ['--options', 'runtime'];
    const timestamp = identity.startsWith('Developer ID Application:') ? ['--timestamp'] : [];
    execFileSync(
      'codesign',
      ['--force', ...runtime, '--sign', identity, ...timestamp, ...extra, file],
      { stdio: 'inherit' },
    );
    execFileSync('codesign', ['--verify', '--strict', file]);
  };
  for (const helper of ['node', 'commit', 'nearby']) sign(join(contents, 'Resources', helper));
  sign(join(contents, 'Frameworks/PulseShared.dylib'));
  sign(app, '--entitlements', entitlements);
  execFileSync('codesign', ['--verify', '--deep', '--strict', app]);
}
