# Agent P felhő – telepítés
Kell: Node.js, Cloudflare-fiók, bekapcsolt R2. A parancsokat a `cloud` mappában futtasd.

    npx wrangler login
    npx wrangler d1 create agent-p          # a kapott database_id kerüljön a wrangler.jsonc-be
    npx wrangler r2 bucket create agent-p-photos
    npx wrangler d1 execute agent-p --remote --file=schema.sql
    npx wrangler deploy
    npx wrangler secret put PASSWORD        # hosszú jelszó a böngészőhöz
    npx wrangler secret put SYNC_TOKEN      # hosszú véletlen szöveg az asztali programnak
