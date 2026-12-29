# Hosting Codeguard

One image runs the whole desk: the interface, the agents (Claude Code), the audit tools, the
reviewer team and Foundry. Agents use your Anthropic API key. Do not use a personal Claude login.

**The agents can run commands and read files in the container, including the API key.** Use a key
made for this with a low spend limit, audit only code you trust, and keep the desk private.

## Run it with Docker

The first build downloads the public libraries the app is built on, and takes a while.

```bash
./deploy/build.sh
export ANTHROPIC_API_KEY=... DESK_ADMIN_EMAIL=you@example.com
docker compose -f deploy/docker-compose.yml up -d
docker compose -f deploy/docker-compose.yml exec desk cat /data/home/.claude/desk/admin-password
```

Open http://localhost:8080 and sign in with that password.

Pick the code to audit (the sample lending pool is the default):

```bash
docker compose -f deploy/docker-compose.yml exec desk codeguard-target https://github.com/owner/repo
```

## Run it on Vercel

The site in `landing/` is a normal Vercel project. The desk runs next to it in Vercel Sandbox, from
the same image. `/desk` on the site opens the desk when it is on, and says so when it is off.

Run these from `landing/`:

1. `npm install`, then `npx vercel link` (creates the project) and `npx vercel env pull`.
2. Push the image and wait until the project's registry page shows it as **Ready**:

   ```bash
   npx vercel vcr login docker
   docker tag codeguard-desk:local vcr.vercel.com/<team>/<project>/codeguard-desk:latest
   docker push vcr.vercel.com/<team>/<project>/codeguard-desk:latest
   ```

3. Set `ANTHROPIC_API_KEY`, `DESK_ADMIN_EMAIL` and `DESK_ADMIN_PASSWORD` in your shell, then:

   ```bash
   DESK_HOURS=0.75 node --env-file=.env.local desk.mjs start
   node --env-file=.env.local desk.mjs target https://github.com/owner/repo
   node --env-file=.env.local desk.mjs stop
   ```

   The password is set on the first start only. `.env.local` expires after 12 hours; run
   `npx vercel env pull` again.

4. Publish the site: `npx vercel deploy` for a private preview, `npx vercel deploy --prod` to go live.

Files are kept between runs. An image built on an Apple laptop is arm64, which Vercel runs in beta
and only in `iad1`; for other regions build with `--platform linux/amd64` and set `DESK_ARCH=amd64`.

| Plan | Longest run | Desk (4 vCPU, 8 GB) while on |
|---|---|---|
| Hobby | 45 minutes (`DESK_HOURS=0.75`) | Free within the monthly allowance |
| Pro ($20 a month) | 24 hours | About $0.17 an hour idle, up to $0.68 with every core busy |

Rates checked on 2026-12-29: $0.128 per busy CPU hour, $0.0212 per GB hour. AI usage is billed by
Anthropic on top.

## Run it on AWS

For a desk that is always on, use one Lightsail or EC2 server with 4 vCPU, 8 GB or more and 80 GB
of disk. Install Docker, copy the image over, and start the same compose file. Put a reverse proxy
with HTTPS in front, set `DESK_PUBLIC_URL` to its address, and leave port 8080 closed.

## Limits

- In plain Docker the proof runner cannot cut a proof off from the internet, because Docker forbids
  it. The startup log says `proof network access blocked` or `NOT blocked`.
- One container is one desk with one target at a time.
