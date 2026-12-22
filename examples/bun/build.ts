import reylo from "reylo/bun";

// Reylo's Bun plugin builds each .sql import into the bundle, which then runs without the preload
const result = await Bun.build({
  entrypoints: ["src/main.ts"],
  target: "bun",
  plugins: [reylo()],
  outdir: "dist",
});
for (const output of result.outputs) console.log(`built ${output.path}`);
