// Starts, stops or locates the hosted desk. Usage: node desk.mjs start|stop|url|target <git-url>
import { Sandbox } from "@vercel/sandbox";

const name = "codeguard-desk";
const port = 8080;
const hours = Number(process.env.DESK_HOURS ?? 2);
const action = process.argv[2];

function required(key) {
  const value = process.env[key];
  if (!value) throw new Error(`set ${key}`);
  return value;
}

async function start() {
  const env = {
    ANTHROPIC_API_KEY: required("ANTHROPIC_API_KEY"),
    DESK_ADMIN_EMAIL: required("DESK_ADMIN_EMAIL"),
    DESK_ADMIN_PASSWORD: required("DESK_ADMIN_PASSWORD"),
  };
  const desk = await Sandbox.getOrCreate({
    name,
    image: process.env.DESK_IMAGE ?? "codeguard-desk:latest",
    architecture: process.env.DESK_ARCH ?? "arm64",
    resources: { vcpus: 4 },
    ports: [port],
    timeout: hours * 3_600_000,
    resume: true,
  });
  const url = desk.domain(port);
  if (await healthy(url)) return console.log(`already running: ${url}`);
  await desk.runCommand({
    cmd: "codeguard-start",
    detached: true,
    env: { ...env, OPENCOMPANY_PUBLIC_URL: url },
  });
  for (let attempt = 0; attempt < 60; attempt++) {
    if (await healthy(url)) return console.log(`running for ${hours} h: ${url}`);
    await new Promise((resolve) => setTimeout(resolve, 2000));
  }
  throw new Error("the desk did not become healthy within 2 minutes");
}

async function target(source) {
  if (!source) throw new Error("give a git address or the name of an earlier target");
  const desk = await Sandbox.get({ name });
  const result = await desk.runCommand("codeguard-target", [source]);
  console.log((await result.stdout()) + (await result.stderr()));
  process.exitCode = result.exitCode;
}

async function healthy(url) {
  return fetch(`${url}/healthz`, { signal: AbortSignal.timeout(4000) }).then((r) => r.ok, () => false);
}

if (action === "start") await start();
else if (action === "stop") await (await Sandbox.get({ name })).stop();
else if (action === "url") console.log((await Sandbox.get({ name })).domain(port));
else if (action === "target") await target(process.argv[3]);
else throw new Error("usage: node desk.mjs start|stop|url|target <git-url>");
