import { createInterface } from 'node:readline';
import { startDevices } from 'pulse-devices';
import { initialize } from './storage.mjs';
import { setNetworks, stop } from './transport.mjs';

let devices;
const lines = createInterface({ input: process.stdin });
lines.on('line', (line) => {
  const command = JSON.parse(line);
  if (!devices) {
    initialize(command.root, command.key);
    setNetworks(command.networks);
    devices = startDevices((frame) => process.stdout.write(JSON.stringify(frame) + '\n'));
  } else if (command.op === 'networks') {
    setNetworks(command.networks);
  } else {
    devices.command(command);
  }
});
lines.on('close', () => {
  devices?.stop();
  stop();
});
