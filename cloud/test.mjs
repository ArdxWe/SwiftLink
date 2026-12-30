import assert from "node:assert/strict";
import { Miniflare } from "miniflare";
import { randomBytes, createHmac, generateKeyPairSync, sign } from "node:crypto";
import { spawn } from "node:child_process";
import { once } from "node:events";

let usage = 123, issued = 0;
const relay = process.env.SWIFTLINK_TEST_RELAY === "1";
const mfOptions = {
  bindings: {TURN_ENABLED:"1", TURN_ALLOWED_IPS:"127.0.0.1,local,::1", TURN_KEY_ID:"a".repeat(32),
    TURN_ACCOUNT_ID:"b".repeat(32),TURN_KEY_API_TOKEN:"mock",TURN_ANALYTICS_TOKEN:"read"},
  outboundService: async req => {
    if (req.url === "https://api.cloudflare.com/client/v4/graphql") {
      assert.equal(req.headers.get("authorization"),"Bearer read");
      if (usage === null) return Response.json({errors:[{}]});
      return Response.json({data:{viewer:{accounts:[{callsTurnUsageAdaptiveGroups:[{sum:{egressBytes:usage}}]}]}}});
    }
    assert.equal(req.url,"https://rtc.live.cloudflare.com/v1/turn/keys/"+"a".repeat(32)+"/credentials/generate-ice-servers");
    assert.equal(req.headers.get("authorization"),"Bearer mock");
    assert.deepEqual(await req.json(),{ttl:3600});
    issued++;
    return Response.json({iceServers:[{username:"local",credential:"loopback-only"}]});
  },
  host: "127.0.0.1", modules: true, scriptPath: "worker.mjs",
  compatibilityDate: "2025-09-01",
  durableObjects: { HUB: { className: "Hub", useSQLite: true } }
};
const mf = new Miniflare(mfOptions);
try {
  let url = await mf.ready;
  async function call(op, data = {}, token, status = 200, path="pair") {
    const headers = {"Content-Type":"application/json"};
    if(token) headers.authorization = "Bearer " + token;
    const res = await fetch(new URL(path,url),{method:"POST",headers,body:JSON.stringify({op,...data})});
    assert.equal(res.status,status,op);
    return res.json();
  }
  const pub = () => randomBytes(32).toString("base64url");
  const key = pub(), body = randomBytes(100).toString("base64url");
  assert.deepEqual(await call("status"),{directOnly:false});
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
  async function round(compat=false, version="1"){
    const a=await call("create",{key:pub(),turn:version});
    const b=await call("join",{key:pub(),code:a.code,...(!compat && {turn:version})});
    assert.equal(b.retry,compat?undefined:true);
    await call("turn",{},a.token,403);
    await call("offer",{body},a.token);
    await call("answer",{body},b.token);
    const answer = await call("poll",{},a.token);
    assert.equal(answer.retry,compat?undefined:true);
    if(compat) return call("turn",{},a.token,410);
    assert.deepEqual(await call("turn",{},b.token),{waiting:true});
    return [a.token,b.token];
  }
  await round(true);
  const [a,b]=await round();
  assert.equal(issued,0);
  await call("relayOffer",{body},a,403);
  assert.equal((await call("turn",{},a)).turn.username,"local");
  await call("turn",{},a,403);
  await call("relayOffer",{body},a);
  await call("relayAnswer",{body},b,403);
  assert.equal((await call("turn",{},b)).turn.username,"local");
  assert.deepEqual(await call("poll",{},b),{body});
  await call("relayAnswer",{body},b);
  assert.deepEqual(await call("poll",{},a),{body});
  await call("turn",{},b,410);
  for (usage of [800_000_000_000,null]){
    const [blocked]=await round();
    assert.deepEqual(await call("turn",{},blocked),{turn:null});
    await call("close",{},blocked);
  }
  assert.equal(issued,2);
  console.log("PASS compatibility, TURN roles, replay, budget and analytics outage");
  usage=0;
  if(process.argv[2]){
    await mf.setOptions({...mfOptions,bindings:{...mfOptions.bindings, TURN_ENABLED:process.env.SWIFTLINK_TEST_DIRECT_ONLY?"0":"1"}});
    url=await mf.ready;
    const child=spawn(process.argv[2],["--smoke"],{stdio:"inherit",env:{...process.env,SWIFTLINK_TEST_PORT:url.port}});
    assert.equal((await once(child,"exit"))[0],0);
    assert.equal(issued,relay ? 6 : 2);
  }
  for(let i=0;i<10;i++){
    const r=await fetch(new URL("pair",url),{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({op:"join",code:"000000",key:pub()})});
    if(r.status===429)break;
    assert.ok(i<9);
  }
  console.log("PASS rate limit");
  const secret = randomBytes(32).toString("hex");
  const {publicKey, privateKey} = generateKeyPairSync("ed25519");
  const signed = (op,code="",stamp=String(Math.floor(Date.now()/1000)),version="3")=>{
    const key=pub();
    const message=["SwiftLink-TURN-v"+version,op,code,key,stamp].join("|");
    return {key, turn:version, stamp, proof:sign(null,Buffer.from(message),privateKey).toString("base64url")};
  };
  await mf.setOptions({...mfOptions,bindings:{TURN_ENABLED:"1",TURN_NODES:[{id:"test",host:"192.0.2.7",port:3479,enabled:true,legacy:true,secret:"COTURN_SECRET"}],TURN_DEVICE_KEY:publicKey.export({format:"jwk"}).x,COTURN_SECRET:secret}});
  url=await mf.ready;
  const old = await call("create",{key:pub(),turn:"1"});
  assert.equal((await call("join",{key:pub(),code:old.code,turn:"2"})).retry,undefined);
  const create = signed("create");
  async function pair(host,guest,accept){
    const a=await call("create",host);
    const b=await call("join",{code:a.code,...guest(a.code)});
    assert.equal(!!b.retry,accept);
    return [a.token,b.token];
  }
  const plain=()=>({key:pub(),turn:"3"});
  await pair(plain(),plain,false);
  await pair({...create,key:pub()},plain,false);
  await pair(signed("create","","1000000000"),plain,false);
  await pair(plain(),code=>signed("join","000000"),false);
  await pair(plain(),code=>signed("join",code),true);
  const peers=await pair(create,plain,true);
  await pair(create,plain,false);
  await call("offer",{body},peers[0]);
  await call("answer",{body},peers[1]);
  assert.equal((await call("poll",{},peers[0])).retry,true);
  assert.deepEqual(await call("turn",{},peers[1]),{waiting:true});
  for (const peer of peers) {
    const {turn} = await call("turn",{},peer);
    assert.equal(turn.provider,"shanghai");
    assert.deepEqual(turn.endpoint,{host:"192.0.2.7",port:3479});
    assert.ok(Math.abs(Number(turn.username.split(":")[0])-Date.now()/1000-3600)<5);
    assert.equal(turn.credential,createHmac("sha1",secret).update(turn.username).digest("base64"));
  }
  console.log("PASS coturn credentials, expiry and legacy client isolation");
  const legacy = {id:"old",host:"192.0.2.1",port:3478,enabled:true,legacy:true,secret:"COTURN_SECRET"};
  const next = {id:"new",host:"192.0.2.2",port:5348,enabled:true,secret:"COTURN_SECRET_NEXT"};
  const nextSecret = randomBytes(32).toString("hex");
  async function setNodes(nodes) {
    await mf.setOptions({...mfOptions,bindings:{TURN_ENABLED:"1",TURN_NODES:nodes,
      TURN_DEVICE_KEY:publicKey.export({format:"jwk"}).x,COTURN_SECRET:secret,COTURN_SECRET_NEXT:nextSecret}});
    url=await mf.ready;
  }
  async function endpoints(host,guest){
    const [a,b]=await pair(host,guest,true);
    await call("offer",{body},a);
    await call("answer",{body},b);
    assert.equal((await call("poll",{},a)).retry,true);
    await call("turn",{},b);
    const left=(await call("turn",{},a)).turn;
    const right=(await call("turn",{},b)).turn;
    assert.deepEqual(left.endpoint,right.endpoint);
    for (const t of [left,right]) {
      const signingKey=t.endpoint.host===legacy.host?secret:nextSecret;
      assert.equal(t.credential,createHmac("sha1",signingKey).update(t.username).digest("base64"));
      assert.deepEqual(Object.keys(t).sort(),["credential","endpoint","provider","username"]);
    }
    await call("close",{},a);
    return left.endpoint;
  }
  await setNodes([{...legacy,enabled:false},{...next,port:0}]);
  assert.deepEqual(await call("status"),{directOnly:true});
  await setNodes([legacy,next]);
  assert.equal((await endpoints(signed("create"),()=>({key:pub(),turn:"2"}))).host,legacy.host);
  assert.equal((await endpoints(signed("create","",undefined,"2"),plain)).host,legacy.host);
  await endpoints(signed("create"),plain);
  await setNodes([{...legacy,enabled:false},next]);
  assert.deepEqual(await endpoints(signed("create"),plain),{host:next.host,port:next.port});
  await pair(signed("create"),()=>({key:pub(),turn:"2"}),false);
  console.log("PASS dynamic endpoints, paired node selection, legacy and disabled nodes");
} finally {await mf.dispose();}
