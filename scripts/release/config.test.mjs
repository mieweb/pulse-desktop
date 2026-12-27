import assert from 'node:assert/strict';
import test from 'node:test';
import { config, dmgName, revision, tag, validateRelease, verifyTag, version } from './config.mjs';

test('builds the release from main or its matching tag and pinned source only', () => {
  validateRelease('refs/heads/main', revision);
  validateRelease('refs/tags/' + tag, revision);
  assert.throws(() => validateRelease('refs/tags/v9.9.9', revision));
  assert.throws(() => validateRelease('refs/heads/feature', revision));
  assert.throws(() => validateRelease('refs/heads/main', 'main'));
  assert.throws(() => validateRelease('refs/heads/main', '0'.repeat(40)));
  assert.equal(config.bundle.windows.wix.version, version.split('-')[0]);
  assert.match(config.bundle.macOS.bundleVersion, /^[1-9]\d*$/);
});

test('separate installers identify their actual CPU and full version', () => {
  for (const arch of ['arm64', 'x64']) {
    assert.equal(dmgName(arch), 'Pulse-Desktop-' + version + '-mac-' + arch + '.dmg');
  }
  assert.throws(() => dmgName('universal'));
});

test('a lightweight or annotated release tag must still resolve to this commit', () => {
  const commit = '1'.repeat(40);
  const object = '2'.repeat(40);
  const ref = 'refs/tags/' + tag;
  verifyTag(commit + '\t' + ref, commit);
  const annotated = object + '\t' + ref + '\n' + commit + '\t' + ref + '^{}';
  verifyTag(annotated, commit);
  assert.throws(() => verifyTag(annotated, object));
  assert.throws(() => verifyTag('', commit));
  assert.throws(() => verifyTag(object + '\t' + ref, commit));
});
