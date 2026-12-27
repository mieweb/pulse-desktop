import assert from 'node:assert/strict';
import test from 'node:test';
import { config, dmgName, revision, tag, validateRelease, version } from './config.mjs';

test('builds the release from main or its matching tag and pinned source only', () => {
  validateRelease('refs/heads/main', revision);
  validateRelease('refs/tags/' + tag, revision);
  assert.throws(() => validateRelease('refs/tags/v9.9.9', revision));
  assert.throws(() => validateRelease('refs/heads/feature', revision));
  assert.throws(() => validateRelease('refs/heads/main', 'main'));
  assert.throws(() => validateRelease('refs/heads/main', '0'.repeat(40)));
  assert.match(config.bundle.macOS.bundleVersion, /^[1-9]\d*$/);
});

test('separate installers identify their actual CPU and full version', () => {
  for (const arch of ['arm64', 'x64']) {
    assert.equal(dmgName(arch), 'Pulse-Desktop-' + version + '-mac-' + arch + '.dmg');
  }
  assert.throws(() => dmgName('universal'));
});
