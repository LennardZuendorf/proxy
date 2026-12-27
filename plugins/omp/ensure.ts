import { execFile } from "node:child_process";

// A cold start can wait for Meridian, so allow more than rproxy's own limit.
const WAIT = 60_000;
let reported: string | undefined;

/** Start the rproxy server unless it runs or the user stopped it. Never rejects. */
export function ensureServer(executable: string): Promise<void> {
  return new Promise((resolve) => {
    execFile(executable, ["ensure"], { timeout: WAIT }, (error, _stdout, stderr) => {
      const problem = error ? stderr.trim() || error.message : undefined;
      // Clients call this before each request. Say each problem once.
      if (problem && problem !== reported) console.warn(`rproxy: ${problem}`);
      reported = problem;
      resolve();
    });
  });
}
