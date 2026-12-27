import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const root = fileURLToPath(new URL('../../', import.meta.url));
export const config = JSON.parse(
  readFileSync(new URL('../../src-tauri/tauri.conf.json', import.meta.url)),
);
export const revision = readFileSync(new URL('pulse-revision', import.meta.url), 'utf8').trim();
export const version = config.version;
export const tag = 'v' + version;

export function validateRelease(ref, sha) {
  if (!/^([0-9]+\.){2}[0-9]+(-(beta|rc)\.[1-9]\d*)?$/.test(version))
    throw new Error('Use a numeric version, beta.N or rc.N in tauri.conf.json.');
  if (!/^[0-9a-f]{40}$/.test(sha) || sha !== revision) throw new Error('Wrong Pulse revision.');
  if (ref !== 'refs/heads/main' && ref !== 'refs/tags/' + tag)
    throw new Error('Release from main or the matching tag ' + tag);
}

export function dmgName(arch) {
  if (!['arm64', 'x64'].includes(arch)) throw new Error('Unsupported Mac architecture');
  return `Pulse-Desktop-${version}-mac-${arch}.dmg`;
}
