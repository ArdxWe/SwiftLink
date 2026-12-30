// Provision this macOS user's relay identity. Print only the public key.
import {mkdirSync, readFileSync, writeFileSync, lstatSync} from "node:fs";
import {createPrivateKey, createPublicKey, generateKeyPairSync} from "node:crypto";
import {homedir} from "node:os";
import {join} from "node:path";
const dir = join(homedir(), "Library/Application Support/SwiftLink");
mkdirSync(dir, {recursive:true,mode:0o700});
const path = join(dir,"relay-device.key");
try {
  const {privateKey} = generateKeyPairSync("ed25519");
  writeFileSync(path, Buffer.from(privateKey.export({format:"jwk"}).d,"base64url"),
    {flag:"wx", mode:0o600});
} catch (e) { if (e.code !== "EEXIST") throw e; }
const stat = lstatSync(path);
if (!stat.isFile() || stat.uid !== process.getuid() || stat.mode & 0o077 || stat.size !== 32)
  throw Error("Invalid relay identity or permissions");
const key = createPrivateKey({format:"der",type:"pkcs8",key:Buffer.concat([
  Buffer.from("302e020100300506032b657004220420","hex"),readFileSync(path)])});
console.log(createPublicKey(key).export({format:"jwk"}).x);
