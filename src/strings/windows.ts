export const windowsStrings = {
  title: 'My Devices',
  defaultName: 'My PC',
  opening: 'Opening My Devices…',
  pcName: 'PC name',
  offerHint: 'Show this name for two minutes to nearby devices on this network.',
  offer: 'Show this PC',
  offering:
    'Visible for two minutes. In Pulse on your phone, choose + → Browse devices → Link device → Find device.',
  waiting: 'Waiting for confirmation on both devices…',
  cancel: 'Cancel',
  compare: 'Compare all six digits on both devices.',
  access:
    'Only link devices you own. Linked devices can introduce one another and preview or record the selected frame with audio.',
  decline: 'Decline',
  confirm: 'Codes match',
  devices: 'Linked devices',
  empty: 'No linked devices yet',
  confirmUnlink:
    'Unlink this device and stop its remote access? Your saved recordings stay on this PC.',
  unlink: 'Unlink',
  connected: 'Connected',
  offline: 'Offline',
  remote: 'Remote recording',
  showUnlink: 'Unlink…',
  instructions:
    'Choose a 9:16 frame on the PC. On your phone, open a project and choose + → Mac display. The phone uses that label for Windows too.',
  pan: 'Capture uses the primary display. Press Ctrl+Alt and an arrow key in Pulse to pan.',
  link: (name: string) => `Link ${name}?`,
  code: (digits: string) => `Code ${digits.split('').join(' ')}`,
  remoteLabel: (name: string) => `Remote recording for ${name}`,
  unlinkLabel: (name: string) => `Unlink ${name}`,
};
