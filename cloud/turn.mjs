// Keep signing secrets out of the address list, database and client responses.
export const selfHosted = env => env.TURN_NODES !== undefined || env.COTURN_SECRET !== undefined;
function nodes(env) {
  if (!Array.isArray(env.TURN_NODES)) return [];
  const active = env.TURN_NODES.filter(n => n?.enabled === true);
  if (new Set(active.map(n => n.id)).size !== active.length) return [];
  return active.filter(n => {
    if (typeof n.host !== "string" || !/^[a-z0-9-]{1,48}$/.test(n.id ?? "") ||
        !Number.isInteger(n.port) || n.port < 1 || n.port > 65535 ||
        !/^COTURN_SECRET(?:_[A-Z0-9_]+)?$/.test(n.secret) ||
        !/^[a-f0-9]{64}$/.test(env[n.secret] || "")) return false;
    const parts = n.host.split(".");
    return parts.length === 4 && parts.every(x => /^(0|[1-9][0-9]{0,2})$/.test(x) && +x <= 255);
  });
}
const routeKey = n => [n.id,n.host,n.port,n.secret].join("|");
export function selectRoute(env, legacy) {
  const options = nodes(env).filter(n => !legacy || n.legacy === true);
  if (!options.length || (legacy && options.length !== 1)) return null;
  return routeKey(options[crypto.getRandomValues(new Uint32Array(1))[0] % options.length]);
}
export function supports(env, version) {
  if (selfHosted(env)) return version === "3" || (version === "2" && !!selectRoute(env,true));
  return ["1","2","3"].includes(version);
}
export function configured(env) {
  if (selfHosted(env))
    return !!(env.TURN_ENABLED === "1" && /^[A-Za-z0-9_-]{43}$/.test(env.TURN_DEVICE_KEY || "") && nodes(env).length);
  return !!(env.TURN_ENABLED === "1" && /^[0-9a-f]{32}$/i.test(env.TURN_KEY_ID || "") &&
    /^[0-9a-f]{32}$/i.test(env.TURN_ACCOUNT_ID || "") && env.TURN_KEY_API_TOKEN &&
    env.TURN_ANALYTICS_TOKEN && env.TURN_ALLOWED_IPS);
}
export function allowed(env, ip) {
  return !selfHosted(env) && configured(env) && env.TURN_ALLOWED_IPS.split(",").map(x => x.trim()).includes(ip);
}
// Bind authorization to one role, invitation, and ephemeral public key.
export async function verifiedDevice(env, data, now) {
  const {stamp, proof, op, code, key} = data;
  if (!selfHosted(env) || !configured(env) || !supports(env,data.turn) ||
      typeof stamp !== "string" || !/^\d{10}$/.test(stamp) ||
      Math.abs(now - Number(stamp)*1000) > 90000 ||
      typeof proof !== "string" || !/^[A-Za-z0-9_-]{86}$/.test(proof)) return false;
  try {
    const decode = x => Uint8Array.from(atob(x.replace(/-/g,"+").replace(/_/g,"/")),c=>c.charCodeAt(0));
    const device = await crypto.subtle.importKey("raw", decode(env.TURN_DEVICE_KEY), "Ed25519", false, ["verify"]);
    const message = ["SwiftLink-TURN-v"+data.turn,op,op==="join"?code:"",key,stamp].join("|");
    return await crypto.subtle.verify("Ed25519",device,decode(proof),new TextEncoder().encode(message));
  } catch { return false; }
}
async function post(url, token, data) {
  const r = await fetch(url, {
    method: "POST", redirect: "manual", signal: AbortSignal.timeout(3500),
    headers: {Authorization: "Bearer " + token, "Content-Type": "application/json"},
    body: JSON.stringify(data)
  });
  if (!r.ok) throw Error("TURN provider unavailable");
  return r.json();
}
export async function issue(env, now, route) {
  if (selfHosted(env)) {
    const node = nodes(env).find(n => routeKey(n) === route);
    if (!node) return null;
    const username = Math.floor(now / 1000 + 3600) + ":" + crypto.randomUUID();
    const enc = new TextEncoder();
    const key = await crypto.subtle.importKey("raw", enc.encode(env[node.secret]),
      {name:"HMAC", hash:"SHA-1"}, false, ["sign"]);
    const mac = await crypto.subtle.sign("HMAC", key, enc.encode(username));
    return {provider:node.legacy ? "shanghai" : "coturn",
      endpoint:{host:node.host,port:node.port}, username, credential:btoa(String.fromCharCode(...new Uint8Array(mac)))};
  }
  const today = new Date(now).toISOString().slice(0,10);
  const start = today.slice(0,8) + "01";
  const result = await post("https://api.cloudflare.com/client/v4/graphql", env.TURN_ANALYTICS_TOKEN, {
    query: `{viewer {accounts(filter:{accountTag:"${env.TURN_ACCOUNT_ID}"}) {
      callsTurnUsageAdaptiveGroups(limit:1,filter:{date_geq:"${start}",date_leq:"${today}"}) {
        sum {egressBytes}
      }
    }}}`
  });
  const rows = result.data?.viewer?.accounts?.[0]?.callsTurnUsageAdaptiveGroups;
  if (result.errors?.length || !Array.isArray(rows)) throw Error("Missing usage");
  const bytes = rows.length ? rows[0]?.sum?.egressBytes : 0;
  if (!Number.isSafeInteger(bytes) || bytes < 0 || bytes >= 800_000_000_000) return null;
  const data = await post(
    `https://rtc.live.cloudflare.com/v1/turn/keys/${env.TURN_KEY_ID}/credentials/generate-ice-servers`,
    env.TURN_KEY_API_TOKEN, {ttl:3600});
  const server = data.iceServers?.find(s => s.username && s.credential);
  if (!server || ![server.username,server.credential].every(s => typeof s === "string" && s.length <= 512))
    throw Error("Invalid TURN response");
  return {username:server.username, credential:server.credential};
}
