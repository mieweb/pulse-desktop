import gt from 'semver/functions/gt.js';
import prerelease from 'semver/functions/prerelease.js';
import valid from 'semver/functions/valid.js';

const repository = 'mieweb/pulse-desktop';
export const releasesPage = `https://github.com/${repository}/releases`;

// Use the packaged target. The webview can report MacIntel even on Apple silicon.
export function installerFor(platform: string, arch: string) {
  if (platform === 'darwin' && arch === 'aarch64') return { platform: 'appleSilicon' as const, suffix: 'mac-arm64.dmg' };
  if (platform === 'darwin' && arch === 'x86_64') return { platform: 'intelMac' as const, suffix: 'mac-x64.dmg' };
  if (platform === 'windows' && arch === 'x86_64') return { platform: 'windowsX64' as const, suffix: 'windows-x64-setup.exe' };
  return null;
}

type Asset = { name: string; state: string; size: number; browser_download_url: string };
export type Update = { version: string; download: string; notes: string };

export function selectUpdate(releases: unknown, installed: string, suffix: string): Update | null {
  if (!Array.isArray(releases) || !valid(installed)) throw new Error('Invalid release data');
  const previews = prerelease(installed) !== null;
  let update: Update | null = null;
  for (const release of releases) {
    if (release?.draft !== false || !Array.isArray(release.assets)) continue;
    const tag = release.tag_name;
    const version = typeof tag === 'string' && valid(tag);
    if (!version || tag !== `v${version}` || !gt(version, update?.version ?? installed)) continue;
    if (!previews && (release.prerelease !== false || prerelease(version))) continue;

    // Never open URLs supplied by a release. Match an uploaded artifact at the exact official path.
    const name = `Pulse-Desktop-${version}-${suffix}`;
    const download = `${releasesPage}/download/${tag}/${name}`;
    if (release.assets.some((asset: Asset) =>
      asset?.name === name && asset.state === 'uploaded' && asset.size > 0 && asset.browser_download_url === download
    )) update = { version, download, notes: `${releasesPage}/tag/${tag}` };
  }
  return update;
}

export async function checkReleases(installed: string, suffix: string, signal: AbortSignal) {
  const response = await fetch(`https://api.github.com/repos/${repository}/releases?per_page=100`, {
    signal, credentials: 'omit', referrerPolicy: 'no-referrer', redirect: 'error', cache: 'no-store',
  });
  if (!response.ok) throw new Error('Release check failed');
  return selectUpdate(await response.json(), installed, suffix);
}
