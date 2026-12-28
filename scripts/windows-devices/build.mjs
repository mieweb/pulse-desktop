// Build the same personal device state machine as the phone and Mac. Only the
// network transport, platform keystore and the UI bridge are Windows-specific.
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const pulse = resolve(process.argv[2] ?? '../pulse');
const test = process.argv.includes('--test');
if (process.versions.node.split('.')[0] !== '24' || (!test && process.platform !== 'win32'))
  throw new Error('Use the official Node 24 Windows distribution to build the packaged service.');
const output = resolve(here, '../../target', test ? 'windows-devices-test' : 'windows-devices');
const nearby = join(pulse, 'scripts/nearby-mac');
const { build } = createRequire(join(pulse, 'package.json'))('esbuild');
mkdirSync(output, { recursive: true });
const bundle = await build({
  absWorkingDir: here,
  entryPoints: ['service.mjs'],
  bundle: true,
  platform: 'node',
  target: 'node24',
  format: 'cjs',
  metafile: true,
  outfile: join(output, 'devices.cjs'),
  plugins: [
    {
      name: 'windows-personal-links',
      setup(builder) {
        builder.onResolve({ filter: /^pulse-devices$/ }, () => ({
          path: join(nearby, 'devices.mjs'),
        }));
        builder.onResolve({ filter: /^pulse-access$/ }, () => ({
          path: join(pulse, 'src/features/collab/access.ts'),
        }));
        builder.onResolve({ filter: /^\.\/(nearby|transport\.mjs)$/ }, () => ({
          path: join(here, 'transport.mjs'),
        }));
        builder.onResolve({ filter: /^\.\/private-record$/ }, () => ({
          path: join(here, 'storage.mjs'),
        }));
        builder.onResolve({ filter: /^\.\/device-agreement$/ }, () => ({
          path: join(here, 'wire.mjs'),
        }));
      },
    },
  ],
});

if (!test) {
  const packages = new Map();
  for (const path of Object.keys(bundle.metafile.inputs)) {
    const match = resolve(here, path)
      .replaceAll('\\', '/')
      .match(/^(.*\/node_modules\/)((?:@[^/]+\/)?[^/]+)\//);
    if (match) packages.set(match[2], join(match[1], match[2], 'LICENSE'));
  }
  const bin = dirname(process.execPath);
  const license = [join(bin, 'LICENSE'), join(bin, '../LICENSE')].find(existsSync);
  if (!license) throw new Error('Missing Node.js LICENSE in the Windows distribution.');
  packages.set('Node.js', license);
  writeFileSync(
    join(output, 'Third Party Notices.txt'),
    [...packages]
      .sort()
      .map(([name, path]) => name + '\n' + readFileSync(path, 'utf8'))
      .join('\n\n'),
  );
  copyFileSync(process.execPath, join(output, 'node.exe'));
}
