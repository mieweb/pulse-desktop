import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, renameSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { signApp } from './release/sign-mac.mjs';
import { config, root, targetDir, version } from './release/config.mjs';

const pulse = resolve(process.argv[2] || join(root, '../pulse'));
const builder = join(pulse, 'scripts/nearby-mac/build.mjs');
if (process.platform !== 'darwin' || !existsSync(join(dirname(builder), 'Devices.swift'))) {
  throw new Error('On a Mac, pass the path to a Pulse checkout with My Devices support.');
}
if (Number(process.versions.node.split('.')[0]) !== 24) throw new Error('Use Node 24.');
const identity = process.env.APPLE_SIGNING_IDENTITY || config.bundle.macOS.signingIdentity;
const run = (cmd, ...args) => execFileSync(cmd, args, { cwd: root, stdio: 'inherit' });

// Finish the local bundle before signing it. No second application, downloaded code,
// shell resolution or development server is needed on the destination machine.
// Tauri invokes Cargo in src-tauri. Keep relative overrides rooted at this workspace.
process.env.CARGO_TARGET_DIR = targetDir;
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
  '--',
  '--locked',
);
const output = join(targetDir, 'release/bundle/macos');
const temp = mkdtempSync(join(output, 'integrating-'));
const app = join(temp, 'Pulse Desktop.app');
const final = join(output, 'Pulse Desktop.app');
const contents = join(app, 'Contents');
try {
  renameSync(join(output, config.productName + '.app'), app);
  run(process.execPath, builder, '--desktop', app);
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
  // Keep the Tauri runtime on the full prerelease channel. Finder needs three integers.
  const plist = join(contents, 'Info.plist');
  run('plutil', '-replace', 'CFBundleShortVersionString', '-string', version.split('-')[0], plist);
  run('plutil', '-insert', 'PulseReleaseVersion', '-string', version, plist);
  signApp(app, identity);
  // A failed build must leave the last good test bundle intact.
  if (existsSync(final)) renameSync(final, join(temp, 'previous.app'));
  renameSync(app, final);
  console.log('Built', final);
} finally {
  const backup = join(temp, 'previous.app');
  if (!existsSync(final) && existsSync(backup)) renameSync(backup, final);
  rmSync(temp, { recursive: true, force: true });
}
