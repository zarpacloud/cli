// No lockfile and no Bun dependency: the Bun API alone says it is a Bun app.
Bun.serve({ port: Bun.env.PORT, fetch: () => new Response('hi') });
