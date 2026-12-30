// The worker behind `src/bridge.ts` (`reylo/register`, `reylo/jest`): it builds a `.sql` file's
// module, which can take a database round trip, while the loading thread blocks on `done`; the
// engine's child processes (src/engine.ts) are this worker's, whose event loop runs while that
// thread waits. It loads the build-time half only when asked (src/tooling-loader.ts), so that a
// failure to load it is an answer and not a silent worker.
import { parentPort } from "node:worker_threads";
import type { MessagePort } from "node:worker_threads";
import { dirname } from "node:path";
import { tooling } from "./tooling-loader.ts";

type Request = { path: string; source: string; running: boolean; modes: Record<string, string | undefined>; port: MessagePort; done: Int32Array };

// The environment as it was when this thread started, the same object for every file (src/loader.ts, `stillResolved`).
const started = { ...process.env };

parentPort!.on("message", async ({ path, source, running, modes, port, done }: Request) => {
  let reply: { code: string } | { error: string };
  try {
    // The worker's environment was copied at startup, before the caller may have set or unset either switch.
    const env = Object.entries(modes).every(([name, value]) => value === started[name]) ? started : { ...started, ...modes };
    const { runtimeModule, sqlModule } = await tooling(dirname(path));
    reply = { code: running ? await runtimeModule(path, source, env) : (await sqlModule(path, source, env)).code };
  } catch (e) {
    reply = { error: (e as Error).message };
  }
  port.postMessage(reply);
  port.close();
  Atomics.store(done, 0, 1);
  Atomics.notify(done, 0);
});
