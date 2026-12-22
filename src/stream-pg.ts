// `db.stream()`'s connection on pg's Pool (src/stream.ts).
import { checkedOut } from "./cancel.ts";
import { asText, cancelPg, giveBack, isPgPool, ownPool, pg, pgLoad, readsText } from "./drivers-postgres.ts";
import type { AnyClient } from "./definition.ts";
import { streaming } from "./stream.ts";

/** `db.stream()` on a pg Pool. */
export const streamPg = (pool: AnyClient) =>
  streaming(pg, pool, async (signal) => {
    if (!isPgPool(pool)) throw new TypeError("stream() takes a connection of its own for each query, and this is a single client: pass reylo() a Pool.");
    readsText(pool);
    const own = await checkedOut<AnyClient>(pool.connect(), signal, giveBack);
    const ignore = () => {};
    own.on("error", ignore);
    let cancel: AnyClient | undefined;
    return {
      ask: (text, values) => own.query({ text, values, rowMode: "array", types: asText }),
      cancel: () => void (cancel = ownPool(pool) ? cancelPg(pool, own) : undefined),
      release(broken) {
        cancel?.stream?.destroy?.();
        own.off("error", ignore);
        own.release(broken || cancel !== undefined);
      },
    };
  }, pgLoad(pool));
