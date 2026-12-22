// `db.stream()`'s connection on pg's Pool (src/stream.ts).
import { checkedOut } from "./cancel.ts";
import { asText, cancelPg, giveBack, isPgPool, ownPool, pg, pgLoad, readsText } from "./drivers-postgres.ts";
import type { AnyClient } from "./definition.ts";
import { streaming } from "./stream.ts";

/** `db.stream()` on a pg Pool. */
export const streamPg = (pool: AnyClient) =>
  streaming(pg, pool, async (_, signal) => {
    if (!isPgPool(pool)) throw new TypeError("stream() takes a connection of its own for each query, and this is a single client: pass reylo() a Pool.");
    readsText(pool);
    const own = await checkedOut<AnyClient>(pool.connect(), signal, giveBack);
    const ignore = () => {};
    own.on?.("error", ignore);
    let cancel: AnyClient | undefined, released = false;
    const release = (broken: boolean) => {
      if (released) return;
      released = true;
      cancel?.stream?.destroy?.();
      own.off?.("error", ignore);
      own.release(broken || cancel !== undefined);
    };
    return {
      ask: (text, values) => own.query({ text, values, rowMode: "array", types: asText }),
      // A pool whose connections take no cancel request ends the connection, and the statement with it.
      cancel: () => void (ownPool(pool) ? (cancel = cancelPg(pool, own)) : release(true)),
      release,
    };
  }, pgLoad(pool));
