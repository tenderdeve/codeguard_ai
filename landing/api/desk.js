import { Sandbox } from "@vercel/sandbox";

const ASLEEP = `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width"><title>Codeguard desk</title>
<body style="margin:0;min-height:100vh;display:grid;place-content:center;text-align:center;background:#0b332c;color:#f5f8f5;font:18px/1.5 Georgia,serif">
<h1 style="font-family:Archivo,sans-serif;margin:0">The desk is off right now</h1>
<p>It runs only while an audit or a demo is on. <a href="/" style="color:#f4bd1a">Back to Codeguard</a></p>`;

export default async function handler(_request, response) {
  response.setHeader("Cache-Control", "no-store");
  try {
    const desk = await Sandbox.get({ name: "codeguard-desk" });
    const url = desk.domain(8080);
    const health = await fetch(`${url}/healthz`, { signal: AbortSignal.timeout(5000) });
    if (health.ok) return response.redirect(302, url);
  } catch (error) {
    console.error("desk is not reachable:", error.message);
  }
  response.setHeader("Content-Type", "text/html; charset=utf-8");
  response.status(503).send(ASLEEP);
}
