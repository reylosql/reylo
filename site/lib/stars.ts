const REPO = 'reylosql/reylo';
const TTL_MS = 3_600_000;

/** The star count once read, for an hour: GitHub answers 60 unauthenticated requests an hour, which a dev server's reloads use up. */
let cached: { stars: number | undefined; at: number } | undefined;
let inflight: Promise<number | undefined> | null = null;

/** Reylo's star count on GitHub, for a star pill, or none when GitHub can't be reached. Read where a page is rendered, at build time. */
export async function fetchStars(): Promise<number | undefined> {
  if (cached && Date.now() - cached.at < TTL_MS) return cached.stars;
  if (!inflight) {
    inflight = (async () => {
      const token = process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN;
      const headers: Record<string, string> = {
        Accept: 'application/vnd.github+json',
        'User-Agent': 'reylo-site',
      };
      if (token) headers.Authorization = `Bearer ${token}`;
      try {
        const res = await fetch(`https://api.github.com/repos/${REPO}`, {
          headers,
          signal: AbortSignal.timeout(4000),
        });
        if (!res.ok) return undefined;
        const repo = (await res.json()) as { stargazers_count?: unknown };
        return typeof repo.stargazers_count === 'number' ? repo.stargazers_count : undefined;
      } catch {
        return undefined;
      }
    })()
      .then((stars) => {
        cached = { stars, at: Date.now() };
        return stars;
      })
      .finally(() => {
        inflight = null;
      });
  }
  return inflight;
}
