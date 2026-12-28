// Only package the final unified app. The Tauri app before integration lacks My Devices.
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, renameSync, rmSync, statSync, symlinkSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { config, defaultApp, dmgName, targetDir, version } from './config.mjs';
import { signApp } from './sign-mac.mjs';

const [mode, architecture = process.arch, input = defaultApp] = process.argv.slice(2);
if (!['--check', '--stage', '--notarize'].includes(mode) || process.platform !== 'darwin')
  throw new Error('Use mac.mjs --check, --stage or --notarize [arm64|x64] [path to app] on a Mac.');
const notarize = mode === '--notarize';
const profile = process.env.NOTARY_PROFILE;
if (notarize && !profile) throw new Error('Set NOTARY_PROFILE to a notarytool Keychain profile.');
const file = dmgName(architecture);
const rehearsal = mode === '--check';
const target = join(targetDir, notarize ? 'release-assets' : rehearsal ? 'test-images' : 'staging');
const identity = rehearsal ? '-' : config.bundle.macOS.signingIdentity;
const arch = architecture === 'x64' ? 'x86_64' : 'arm64';
// Put the temporary image on the destination volume for an atomic final rename.
mkdirSync(target, { recursive: true });
const work = mkdtempSync(join(target, '.pulse-dmg-'));
const source = join(work, 'install');
const mount = join(work, 'mount');
const app = 'Pulse Desktop.app';
const image = join(work, file);
const run = (cmd, ...args) =>
  execFileSync(cmd, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }).trim();

function verify(bundle) {
  const contents = join(bundle, 'Contents');
  const plist = (key) => run('plutil', '-extract', key, 'raw', join(contents, 'Info.plist'));
  if (
    plist('CFBundleShortVersionString') !== version.split('-')[0] ||
    plist('PulseReleaseVersion') !== version ||
    plist('CFBundleIdentifier') !== config.identifier ||
    plist('CFBundleVersion') !== config.bundle.macOS.bundleVersion
  )
    throw new Error('Unexpected bundle identifier or version.');
  const service = statSync(join(contents, 'Resources/service.cjs'));
  if (!service.isFile() || !service.size) throw new Error('Missing Pulse service in the app.');
  for (const binary of [
    'MacOS/' + plist('CFBundleExecutable'),
    'Frameworks/PulseShared.dylib',
    'Resources/node',
    'Resources/commit',
    'Resources/nearby',
  ]) {
    run('lipo', join(contents, binary), '-verify_arch', arch);
  }
  run('codesign', '--verify', '--strict', '--deep', bundle);
}

try {
  mkdirSync(source);
  mkdirSync(mount);
  const staged = join(source, app);
  run('ditto', resolve(input), staged);
  verify(staged);
  signApp(staged, identity);
  symlinkSync('/Applications', join(source, 'Applications'));
  run(
    'hdiutil',
    'create',
    '-fs',
    'HFS+',
    '-format',
    'UDZO',
    '-volname',
    'Pulse Desktop',
    '-srcfolder',
    source,
    image,
  );
  run(
    'codesign',
    ...(rehearsal ? [] : ['--timestamp']),
    '--sign',
    identity,
    '--identifier',
    config.identifier + '.dmg',
    image,
  );
  if (notarize) {
    const auth = [
      '--keychain-profile',
      profile,
      ...(process.env.NOTARY_KEYCHAIN ? ['--keychain', process.env.NOTARY_KEYCHAIN] : []),
    ];
    const report = JSON.parse(
      run('xcrun', 'notarytool', 'submit', image, ...auth, '--wait', '--output-format', 'json'),
    );
    if (report.status !== 'Accepted') {
      if (report.id) {
        const log = JSON.parse(run('xcrun', 'notarytool', 'log', report.id, ...auth));
        console.error(JSON.stringify({ status: log.statusSummary, issues: log.issues }));
      }
      throw new Error('Apple did not accept submission ' + report.id);
    }
    run('xcrun', 'stapler', 'staple', image);
    run('xcrun', 'stapler', 'validate', image);
    run('spctl', '--assess', '--type', 'open', '--context', 'context:primary-signature', image);
  }
  run('codesign', '--verify', '--strict', image);
  run('hdiutil', 'verify', image);
  run('hdiutil', 'attach', '-readonly', '-nobrowse', '-mountpoint', mount, image);
  try {
    verify(join(mount, app));
    if (notarize) run('spctl', '--assess', '--type', 'execute', join(mount, app));
  } finally {
    run('hdiutil', 'detach', mount);
  }
  renameSync(image, join(target, file));
  console.log(
    notarize ? 'Notarized and verified' : 'Test image only. Do not publish.',
    join(target, file),
  );
} finally {
  rmSync(work, { recursive: true, force: true });
}
