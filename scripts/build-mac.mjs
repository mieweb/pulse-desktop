import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, renameSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const pulse = resolve(process.argv[2] || join(root, '../pulse'));
const builder = join(pulse, 'scripts/nearby-mac/build.mjs');
if (process.platform !== 'darwin' || !existsSync(join(dirname(builder), 'DesktopWindow.swift'))) {
  throw new Error('On a Mac, pass the path to a Pulse checkout with Shared Pulses support.');
}
if (Number(process.versions.node.split('.')[0]) !== 24) throw new Error('Use Node 24.');
const config = JSON.parse(readFileSync(join(root, 'src-tauri/tauri.conf.json'), 'utf8'));
const identity = process.env.APPLE_SIGNING_IDENTITY || config.bundle.macOS.signingIdentity;
const run = (cmd, ...args) => execFileSync(cmd, args, { cwd: root, stdio: 'inherit' });

// Finish the local bundle before signing it. No second application, downloaded code,
// shell resolution or development server is needed on the destination machine.
process.env.CARGO_PROFILE_RELEASE_STRIP ??= 'none';
run(
  'npm',
  'run',
  'tauri',
  '--',
  'build',
  '--bundles',
  'app',
  '--config',
  JSON.stringify({ bundle: { macOS: { signingIdentity: '-' } } }),
);
const target = resolve(root, process.env.CARGO_TARGET_DIR || 'target');
const output = join(target, 'release/bundle/macos');
const temp = mkdtempSync(join(output, 'integrating-'));
const app = join(temp, 'Pulse Desktop.app');
const final = join(output, 'Pulse Desktop.app');
const contents = join(app, 'Contents');
const sign = (file, ...extra) => {
  run('codesign', '--force', '--options', 'runtime', '--sign', identity, ...extra, file);
  run('codesign', '--verify', '--strict', '--verbose=2', file);
};
try {
  renameSync(join(output, config.productName + '.app'), app);
  run(process.execPath, builder, '--desktop', app);
  for (const helper of ['node', 'commit', 'nearby']) sign(join(contents, 'Resources', helper));
  sign(join(contents, 'Frameworks/PulseShared.dylib'));
  run(
    'plutil',
    '-replace',
    'CFBundleName',
    '-string',
    'Pulse Desktop',
    join(contents, 'Info.plist'),
  );
  run(
    'plutil',
    '-replace',
    'CFBundleDisplayName',
    '-string',
    'Pulse Desktop',
    join(contents, 'Info.plist'),
  );
  sign(app, '--entitlements', join(root, 'src-tauri/entitlements.plist'));
  run('codesign', '--verify', '--deep', '--strict', app);
  // A failed build must leave the last good test bundle intact.
  if (existsSync(final)) renameSync(final, join(temp, 'previous.app'));
  renameSync(app, final);
  console.log('Built', final);
} finally {
  const backup = join(temp, 'previous.app');
  if (!existsSync(final) && existsSync(backup)) renameSync(backup, final);
  rmSync(temp, { recursive: true, force: true });
}
