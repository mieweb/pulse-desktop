import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { dmgName, revision, tag, validateRelease, verifyTag, version } from './config.mjs';

validateRelease(process.env.GITHUB_REF, revision);
const repo = 'mieweb/pulse-desktop';
const target = process.env.GITHUB_SHA;
if (!/^[a-f0-9]{40}$/.test(target)) throw new Error('Expected a desktop commit.');
const ref = 'refs/tags/' + tag;
if (process.env.GITHUB_REF !== ref) throw new Error('Drafts require a matching release tag.');
const refs = execFileSync(
  'git',
  ['ls-remote', '--tags', 'https://github.com/' + repo + '.git', ref, ref + '^{}'],
  { encoding: 'utf8' },
);
verifyTag(refs, target);
// gh release create can leave a partial draft if the upload fails. Include drafts in
// the authenticated lookup and refuse to create a duplicate or replace any assets.
const releases = execFileSync(
  'gh',
  [
    'api',
    '--paginate',
    'repos/' + repo + '/releases?per_page=100',
    '--jq',
    '.[] | select(.tag_name == "' + tag + '") | .html_url',
  ],
  { encoding: 'utf8' },
).trim();
if (releases) throw new Error('Review the existing release before retrying: ' + releases);
const directory = 'target/release-assets';
const files = ['arm64', 'x64'].map(dmgName);
const checksums = [];
for (const file of files) {
  const hash = createHash('sha256');
  for await (const bytes of createReadStream(join(directory, file))) hash.update(bytes);
  checksums.push(hash.digest('hex') + '  ' + file);
}
await writeFile(join(directory, 'SHA256SUMS.txt'), checksums.join('\n') + '\n');
const notes = [
  'Choose **mac-arm64** for Apple silicon or **mac-x64** for Intel. Open the disk image and drag Pulse Desktop into Applications.',
  'Use macOS 14 or later for My Devices and Shared Pulses. Allow Screen Recording before your first take.',
  'Built with [Pulse ' +
    revision.slice(0, 8) +
    '](https://github.com/mieweb/pulse/commit/' +
    revision +
    ').',
].join('\n\n');
execFileSync(
  'gh',
  [
    'release',
    'create',
    tag,
    '--repo',
    repo,
    '--verify-tag',
    '--draft',
    '--title',
    'Pulse Desktop ' + version,
    '--generate-notes',
    '--notes',
    notes,
    ...(version.includes('-') ? ['--prerelease'] : []),
    ...[...files, 'SHA256SUMS.txt'].map((name) => join(directory, name)),
  ],
  { stdio: 'inherit' },
);
