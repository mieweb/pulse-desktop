import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { defaultApp, version } from './release/config.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const pulse = resolve(process.argv[2] || join(root, '../pulse'));
const app = resolve(process.argv[3] || defaultApp);
const resources = (bundle) => join(bundle, 'Contents/Resources');
const info = JSON.parse(
  execFileSync('plutil', ['-convert', 'json', '-o', '-', join(app, 'Contents/Info.plist')]),
);
assert.equal(info.PulseReleaseVersion, version);
assert.equal(info.CFBundleShortVersionString, version.split('-')[0]);
assert.equal(info.CFBundleIdentifier, 'com.horner.pulse-desktop');
assert.ok(info.NSBonjourServices.includes('_pulse-edit._tcp'));
assert.ok(info.NSBonjourServices.includes('_pulse-offer._tcp'));
assert.ok(info.NSBonjourServices.includes('_pulsecam-ptt._tcp'));
assert.ok(info.NSMicrophoneUsageDescription);
assert.deepEqual(readdirSync(join(app, 'Contents/MacOS')), [info.CFBundleExecutable]);
const library = join(app, 'Contents/Frameworks/PulseShared.dylib');
const symbols = execFileSync('nm', ['-gU', library], { encoding: 'utf8' });
for (const symbol of ['pulse_shared_open_v1', 'pulse_shared_stop_v1', 'pulse_shared_start_v1', 'pulse_shared_devices_v1', 'pulse_shared_reply_v1'])
  assert.ok(symbols.includes('_' + symbol));
for (const part of [
  app,
  library,
  ...['node', 'commit', 'nearby'].map((file) => join(resources(app), file)),
]) {
  execFileSync('codesign', ['--verify', '--deep', '--strict', part]);
}
assert.doesNotMatch(
  readFileSync(join(resources(app), 'service.cjs'), 'utf8'),
  /PULSE_FIXTURE_ROOT|PULSE_NEARBY_TEST|fixtureEditor/,
);
console.log(
  'Single executable, app identity, permissions, signed helpers and editor entry points passed.',
);

// Seed one synthetic owner document with a test-only service. Exercise the final,
// signed Node runtime, native writer and transport using only this disposable home.
const home = mkdtempSync(join(tmpdir(), 'pulse-desktop-check-'));
const fixture = join(home, 'Fixture.app');
async function session(bundle, check) {
  const test = bundle === fixture;
  const env = { ...process.env, HOME: home };
  delete env.NODE_OPTIONS;
  delete env.NODE_PATH;
  if (test) {
    env.PULSE_FIXTURE_ROOT = join(home, 'Library/Application Support/Pulse Nearby');
    env.PULSE_NEARBY_TEST = '1';
  }
  const child = spawn(
    test ? process.execPath : join(resources(app), 'node'),
    ['--jitless', join(resources(bundle), 'service.cjs')],
    { env, stdio: ['pipe', 'pipe', 'inherit'] },
  );
  const exited = once(child, 'exit');
  const frames = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const timeout = setTimeout(() => child.kill(), 30000);
  try {
    await check(
      (message) => child.stdin.write(JSON.stringify(message) + '\n'),
      async (match) => {
        for (;;) {
          const { done, value } = await frames.next();
          if (done) break;
          const frame = JSON.parse(value);
          if (frame.error) throw new Error(frame.error);
          if (match(frame)) return frame;
        }
        throw new Error('The service stopped without the expected reply.');
      },
    );
  } finally {
    child.stdin.end();
    const [code] = await exited;
    clearTimeout(timeout);
    assert.equal(code, 0);
  }
}

try {
  execFileSync(process.execPath, [join(pulse, 'scripts/nearby-mac/build.mjs'), '--test', fixture]);
  const movie = join(home, 'take.mp4');
  writeFileSync(movie, randomBytes(8192));
  let project;
  await session(fixture, async (send, receive) => {
    send({ op: 'fixture', path: movie });
    project = (await receive((f) => f.current?.role === 'owner')).current.id;
  });
  const recording = randomBytes(16384);
  writeFileSync(movie, recording);
  await session(app, async (send, receive) => {
    const initial = await receive((f) => f.current?.id === project);
    assert.equal(initial.current.revision.beats.length, 1);
    send({ op: 'addVideo', project, path: movie, durationMs: 1500, requestId: 'take' });
    assert.ok((await receive((f) => f.requestId === 'take')).saved);
  });
  await session(app, async (_, receive) => {
    const { current } = await receive((f) => f.current?.id === project);
    assert.equal(current.revision.beats.length, 2);
    const beat = current.revision.beats[1];
    assert.equal(beat.durationMs, 1500);
    assert.deepEqual(readFileSync(new URL(beat.uri)), recording);
    assert.deepEqual(readFileSync(movie), recording);
  });
  console.log(
    'The packaged service reopened a shared library and persisted a separate recording across restart.',
  );
} finally {
  rmSync(home, { recursive: true, force: true });
}
