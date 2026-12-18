import fs from 'node:fs';
import path from 'node:path';
import { createHash, createPrivateKey, sign } from 'node:crypto';
import { fileURLToPath } from 'node:url';

const stableVersion = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const maxPayload = 2 * 1024 * 1024 * 1024;
const domain = 'AetherFlow native Windows update v1\n';

export function signedNativeManifest(version, installer, privateKey) {
    if (typeof version !== 'string' || version.length > 32 || !stableVersion.test(version)) {
        throw new Error('Use an exact stable release version.');
    }
    const assetName = 'AetherFlow-Native-' + version + '-Windows-x64-Setup.exe';
    if (path.basename(installer) !== assetName) throw new Error('Not the expected native asset.');
    if (privateKey.type !== 'private' || privateKey.asymmetricKeyType !== 'ed25519') {
        throw new Error('An Ed25519 signing key is required.');
    }
    const original = fs.lstatSync(installer, { bigint: true });
    if (!original.isFile() || original.isSymbolicLink() || original.nlink !== 1n) {
        throw new Error('Expected a regular standalone installer file.');
    }
    const same = (left, right) => left.ino === right.ino && left.dev === right.dev &&
        left.size === right.size && left.nlink === right.nlink &&
        left.ctimeNs === right.ctimeNs && left.mtimeNs === right.mtimeNs;
    const fd = fs.openSync(installer, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0));
    const hash = createHash('sha512');
    let total = 0;
    try {
        const before = fs.fstatSync(fd, { bigint: true });
        if (!same(original, before) || before.size < 256n * 1024n || before.size > BigInt(maxPayload)) {
            throw new Error('Installer size or identity is invalid.');
        }
        const buffer = Buffer.alloc(256 * 1024);
        for (;;) {
            const count = fs.readSync(fd, buffer, 0, buffer.length, null);
            if (!count) break;
            if (total === 0 && (count < 2 || buffer[0] !== 0x4d || buffer[1] !== 0x5a)) {
                throw new Error('Installer is not a Windows executable.');
            }
            total += count;
            if (total > Number(before.size)) throw new Error('Installer grew while checking.');
            hash.update(buffer.subarray(0, count));
        }
        if (total !== Number(before.size) || !same(before, fs.fstatSync(fd, { bigint: true })) ||
            !same(before, fs.lstatSync(installer, { bigint: true }))) {
            throw new Error('Installer changed while checking.');
        }
    } finally { fs.closeSync(fd); }
    // Must match the Signed struct field order in the Rust verifier.
    const payload = {
        schemaVersion: 1, repository: 'shiza2xx/AetherFlow', channel: 'rust-windows-x64',
        version, assetName, size: total, sha512: hash.digest('hex'),
    };
    return { ...payload, signature: sign(null, Buffer.from(domain + JSON.stringify(payload)), privateKey).toString('base64') };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
    const [, , version, installer, out, consent, ...extra] = process.argv;
    if (!version || !installer || !out || consent !== '--key-stdin' || extra.length ||
        path.basename(out) !== 'native-update-manifest.json') {
        throw new Error('Usage: node sign-native-update.mjs VERSION INSTALLER native-update-manifest.json --key-stdin');
    }
    // Only the maintainer's explicit stdin. Never look for stored keys or
    // credentials on disk, and never print or publish the signing key.
    const keyBuffer = Buffer.alloc(16385);
    try {
        let count = 0;
        for (;;) {
            if (count === keyBuffer.length) throw new Error('Signing key input exceeds limit.');
            const n = fs.readSync(0, keyBuffer, count, keyBuffer.length - count, null);
            if (!n) break;
            count += n;
        }
        if (!count) throw new Error('Signing key input is empty.');
        const key = createPrivateKey(keyBuffer.subarray(0, count));
        const manifest = signedNativeManifest(version, installer, key);
        fs.writeFileSync(out, JSON.stringify(manifest) + '\n', { flag: 'wx' });
    } finally { keyBuffer.fill(0); }
}
