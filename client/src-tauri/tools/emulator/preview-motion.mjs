// SPDX-License-Identifier: Apache-2.0
// Run against the installed plugin test APK on a dedicated emulator, with no CDP.
// Usage: node preview-motion.mjs [motion|motion-diagnostic|orientation]
import { execFileSync, spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

const mode = process.argv[2] ?? 'motion';
if (!['motion', 'motion-diagnostic', 'orientation'].includes(mode) || process.argv.length > 3) {
  throw new Error('Usage: node preview-motion.mjs [motion|motion-diagnostic|orientation]');
}
const { ANDROID_SERIAL: serial, ADB_SERVER_SOCKET: server } = process.env;
if (!/^emulator-\d+$/.test(serial ?? '') || !/^tcp:[1-9]\d*$/.test(server ?? '') || server === 'tcp:5037') {
  throw new Error('Select a dedicated emulator on an isolated ADB server.');
}
const adb = (...args) => execFileSync('adb', ['-s', serial, ...args], { encoding: 'utf8', timeout: 10_000 }).trim();
const vector = /^-?(?:\d+\.?\d*|\.\d+)(?::-?(?:\d+\.?\d*|\.\d+)){2}$/;
const sensor = (...args) => {
  const result = adb('emu', 'sensor', ...args);
  if (/(?:^|\n)KO(?=[:\s]|$)/.test(result)) throw new Error(`Emulator sensor console: ${result}`);
  return result;
};
const original = sensor('get', 'acceleration').match(/acceleration\s*=\s*(\S+)/)?.[1];
if (!vector.test(original ?? '')) throw new Error('No emulator accelerometer.');
const settings = new Map();
const getSetting = (key) => adb('shell', 'settings', 'get', 'system', key);
const putSetting = (key, value) => adb('shell', 'settings', 'put', 'system', key, value);
if (mode === 'orientation') {
  for (const key of ['user_rotation', 'accelerometer_rotation']) {
    const value = getSetting(key);
    if (!/^(?:null|[0-3])$/.test(value)) throw new Error(`Unexpected Android value for ${key}: ${value}`);
    settings.set(key, value);
  }
}

async function instrument() {
  const test = spawn('adb', ['-s', serial, 'shell', 'am', 'instrument', '-w', '-r', '-e', 'preview', mode,
    'app.ophio.device.test/app.ophio.device.KeyChecks'], { stdio: ['ignore', 'pipe', 'inherit'] });
  let succeeded = false;
  let passed = false;
  let failure;
  const stop = (reason) => {
    failure ??= reason;
    test.kill();
  };
  const interrupt = () => stop(new Error('Interrupted.'));
  const timer = setTimeout(() => stop(new Error('Instrumentation did not finish in time.')), 240_000);
  process.once('SIGINT', interrupt);
  process.once('SIGTERM', interrupt);
  const lines = createInterface({ input: test.stdout });
  lines.on('line', (line) => {
    console.log(line);
    try {
      const tilt = line.match(/^INSTRUMENTATION_STATUS: preview-motion-tilt=(.*)$/)?.[1];
      if (tilt !== undefined) {
        if (!vector.test(tilt)) throw new Error(`Invalid instrumentation tilt: ${tilt}`);
        sensor('set', 'acceleration', tilt);
      }
      if (line === 'INSTRUMENTATION_CODE: -1') succeeded = true;
      if (line.startsWith('INSTRUMENTATION_RESULT: stream=Preview checks passed: ')) passed = true;
    } catch (error) { stop(error); }
  });
  try {
    const code = await new Promise((resolve, reject) => {
      test.once('error', reject);
      test.once('close', resolve);
    });
    if (failure) throw failure;
    if (code !== 0 || !succeeded || !passed) throw new Error(`Android ${mode} checks failed; see instrumentation output above.`);
  } finally {
    lines.close();
    clearTimeout(timer);
    process.removeListener('SIGINT', interrupt);
    process.removeListener('SIGTERM', interrupt);
  }
}

try {
  sensor('set', 'acceleration', '0:9.8:1.2');
  if (mode === 'orientation') putSetting('accelerometer_rotation', '1');
  await instrument();
} finally {
  const restoreErrors = [];
  try { sensor('set', 'acceleration', original); } catch (error) { restoreErrors.push(error); }
  for (const [key, value] of settings) {
    try {
      if (value === 'null') adb('shell', 'settings', 'delete', 'system', key);
      else putSetting(key, value);
    } catch (error) { restoreErrors.push(error); }
  }
  if (restoreErrors.length) throw new AggregateError(restoreErrors, 'Could not restore emulator settings.');
}
