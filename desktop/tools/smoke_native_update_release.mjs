import fs from 'node:fs';
import path from 'node:path';
import { generateKeyPairSync } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const directory = path.resolve(process.argv[2]);
const exe = path.join(directory, 'AetherFlow-Native-0.1.6-Windows-x64-Setup.exe');
const out = path.join(directory, 'native-update-manifest.json');
const fake = Buffer.alloc(256 * 1024);
fake.write('MZ');
fs.writeFileSync(exe, fake, { flag: 'wx' });
const { privateKey, publicKey } = generateKeyPairSync('ed25519');
const key = privateKey.export({ format: 'pem', type: 'pkcs8' });
const tool = fileURLToPath(new URL('../packaging/sign-native-update.mjs', import.meta.url));
const args = [tool, '0.1.6', exe, out, '--key-stdin'];
const signed = spawnSync(process.execPath, args, { input: key });
if (signed.status !== 0) throw new Error('Synthetic release signing failed.');
const original = fs.readFileSync(out);
const repeat = spawnSync(process.execPath, args, { input: key });
if (repeat.status === 0 || !original.equals(fs.readFileSync(out))) {
    throw new Error('Signer replaced an existing manifest.');
}
const spki = publicKey.export({ format: 'der', type: 'spki' });
const ed25519Header = Buffer.from('302a300506032b6570032100', 'hex');
if (spki.length !== ed25519Header.length + 32 || !spki.subarray(0, ed25519Header.length).equals(ed25519Header)) {
    throw new Error('Unexpected public-key encoding.');
}
fs.writeFileSync(path.join(directory, 'public-key.bin'), spki.subarray(-32), { flag: 'wx' });
console.log('PASS: offline release manifest fixture, fresh ephemeral key, no overwrite or publish.');
