import assert from "node:assert/strict";
import { Miniflare } from "miniflare";
import { randomBytes } from "node:crypto";
import { spawn } from "node:child_process";
import { once } from "node:events";

const mf = new Miniflare({
  host: "127.0.0.1", modules: true, scriptPath: "worker.mjs",
  compatibilityDate: "2025-09-01",
  durableObjects: { HUB: { className: "Hub", useSQLite: true } }
});
try {
  const url = await mf.ready;
  async function call(op, data = {}, token, status = 200, path="pair") {
    const headers = {"Content-Type":"application/json"};
    if(token) headers.authorization = "Bearer " + token;
    const res = await fetch(new URL(path,url),{method:"POST",headers,body:JSON.stringify({op,...data})});
    assert.equal(res.status,status,op);
    return res.json();
  }
  const pub = () => randomBytes(32).toString("base64url");
  const key = pub(), body = randomBytes(100).toString("base64url");
  assert.deepEqual(await call("status"),{directOnly:true});
  await call("status",{},null,404,"v1");
  await call("create",{key:"x"},null,400);
  const {code,token:host} = await call("create",{key});
  assert.match(code,/^\d{6}$/);
  await call("poll",{},null,403);
  assert.deepEqual(await call("poll",{},host),{});
  const other=pub();
  const joins = await Promise.all([200,404].map(async ()=>
    fetch(new URL("pair",url),{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({op:"join",code,key:other})})));
  assert.deepEqual(joins.map(r=>r.status).sort(),[200,404]);
  const guest = await joins.find(r=>r.ok).json();
  assert.equal(guest.key,key);
  assert.notEqual(host,guest.token);
  assert.deepEqual(await call("poll",{},host),{key:other});
  await call("offer",{body},guest.token,403);
  await call("offer",{body},host);
  await call("offer",{body},host,403);
  assert.deepEqual(await call("poll",{},guest.token),{body});
  await call("answer",{body},host,403);
  await call("answer",{body},guest.token);
  await call("answer",{body},guest.token,403);
  assert.deepEqual(await call("poll",{},host),{body});
  await call("poll",{},host,410);
  const session=await call("create",{key:pub()});
  await call("close",{},session.token);
  await call("join",{code:session.code,key:pub()},null,404);
  console.log("PASS one-time pairing, role isolation, replay, close and retired endpoint");
  if(process.argv[2]){
    const child=spawn(process.argv[2],["--smoke"],{stdio:"inherit",env:{...process.env,SWIFTLINK_TEST_PORT:url.port}});
    assert.equal((await once(child,"exit"))[0],0);
  }
  for(let i=0;i<10;i++){
    const r=await fetch(new URL("pair",url),{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({op:"join",code:"000000",key:pub()})});
    if(r.status===429)break;
    assert.ok(i<9);
  }
  console.log("PASS rate limit");
} finally {await mf.dispose();}
