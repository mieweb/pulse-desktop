import assert from 'node:assert/strict';
import test from 'node:test';
import { checkReleases, installerFor, selectUpdate } from '../src/updates.ts';

const apple = 'mac-arm64.dmg';
const intel = 'mac-x64.dmg';
const windows = 'windows-x64-setup.exe';
const repository = 'https://github.com/mieweb/pulse-desktop/releases';

function release(version, suffix = apple) {
  const tag = 'v' + version;
  const name = `Pulse-Desktop-${version}-${suffix}`;
  return {
    draft: false, prerelease: version.includes('-'), tag_name: tag,
    assets: [{ name, state: 'uploaded', size: 3000, browser_download_url: `${repository}/download/${tag}/${name}` }],
  };
}

test('matches the packaged OS and CPU without guessing an unsupported target', () => {
  assert.equal(installerFor('darwin', 'aarch64').suffix, apple);
  assert.equal(installerFor('darwin', 'x86_64').suffix, intel);
  assert.equal(installerFor('windows', 'x86_64').suffix, windows);
  assert.equal(installerFor('windows', 'aarch64'), null);
  assert.equal(installerFor('linux', 'x86_64'), null);
  assert.equal(installerFor(undefined, undefined), null);
});

test('selects the newest compatible build even if a different platform shipped later', () => {
  const releases = [release('1.12.0', intel), release('1.10.0'), release('1.11.0', windows), release('1.9.0')];
  assert.deepEqual(selectUpdate(releases, '1.8.0', apple), {
    version: '1.10.0',
    download: `${repository}/download/v1.10.0/Pulse-Desktop-1.10.0-mac-arm64.dmg`,
    notes: `${repository}/tag/v1.10.0`,
  });
  assert.equal(selectUpdate(releases, '1.8.0', windows).version, '1.11.0');
  assert.equal(selectUpdate(releases, '1.8.0', intel).version, '1.12.0');
  assert.equal(selectUpdate(releases, '1.10.0', apple), null);
  assert.equal(selectUpdate(releases, '2.0.0', apple), null);
  assert.equal(selectUpdate([], '0.1.0', apple), null);
});

test('stable builds skip GitHub previews and prerelease tags even when one flag is missing', () => {
  const releases = [
    release('2.0.0-beta.1'), { ...release('1.8.0'), prerelease: true },
    { ...release('1.7.0-rc.1'), prerelease: false }, { ...release('1.6.0'), draft: true },
  ];
  assert.equal(selectUpdate(releases, '1.0.0', apple), null);
});

test('beta builds order prereleases numerically and advance to the final release', () => {
  const builds = [release('0.1.0-beta.10'), release('0.1.0-beta.9')];
  assert.equal(selectUpdate(builds, '0.1.0-beta.2', apple).version, '0.1.0-beta.10');
  assert.equal(selectUpdate(builds, '0.1.0-rc.1', apple), null);
  assert.equal(selectUpdate([...builds, release('0.1.0')], '0.1.0-rc.1', apple).version, '0.1.0');
});

test('rejects malformed data, draft uploads, lookalike paths and untrusted download hosts', () => {
  const build = release('0.2.0');
  const asset = build.assets[0];
  const invalidAssets = [
    null, {}, { ...asset, state: 'open' }, { ...asset, size: 0 }, { ...asset, name: asset.name + '.zip' },
    { ...asset, browser_download_url: asset.browser_download_url.replace('github.com', 'github.com.evil.test') },
    { ...asset, browser_download_url: asset.browser_download_url.replace('v0.2.0', 'v0.1.0') },
  ];
  assert.equal(selectUpdate([
    null, {}, release('../bad'), { ...build, draft: true }, { ...build, assets: invalidAssets },
  ], '0.1.0', apple), null);
  assert.throws(() => selectUpdate({}, '0.1.0', apple));
  assert.throws(() => selectUpdate([build], 'unknown', apple));
});

test('a request is anonymous, bounded by the caller signal, and fails on GitHub errors', async t => {
  const signal = new AbortController().signal;
  const request = t.mock.method(globalThis, 'fetch', async (url, options) => {
    assert.equal(url, 'https://api.github.com/repos/mieweb/pulse-desktop/releases?per_page=100');
    assert.deepEqual(options, {
      signal, credentials: 'omit', referrerPolicy: 'no-referrer', redirect: 'error', cache: 'no-store',
    });
    return Response.json([release('0.2.0')]);
  });
  assert.equal((await checkReleases('0.1.0', apple, signal)).version, '0.2.0');
  request.mock.mockImplementation(async () => new Response('Rate limited', { status: 403 }));
  await assert.rejects(checkReleases('0.1.0', apple, signal), /Release check failed/);
});
