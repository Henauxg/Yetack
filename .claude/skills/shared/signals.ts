/** How the scripts answer the signals that end them. */

const NUMBERS = { SIGHUP: 1, SIGINT: 2, SIGTERM: 15 } as const;
type Signal = keyof typeof NUMBERS;

/**
 * Calls `end` with the exit code each time one of these signals comes. A signal that the script was
 * started to ignore stays ignored, such as SIGHUP under `nohup`, also if it is not in `names`.
 *
 * Call it before the first `await` of the script. Deno 2.9 replaces what the script was started to
 * ignore with handlers of its own, which end it: at the first listener for any signal, or after half
 * a second without one.
 */
export function onSignals(
  names: readonly Signal[],
  end: (exitCode: number) => void,
): Promise<void> {
  // Read before the first listener, which changes it.
  const ignored = ignoredSignals();
  for (const name of ["SIGHUP", "SIGINT", "SIGTERM"] as const) {
    const number = NUMBERS[name];
    if ((ignored >> BigInt(number - 1)) % 2n === 1n) Deno.addSignalListener(name, () => {});
    // Windows has none of the others.
    else if (names.includes(name) && (Deno.build.os !== "windows" || name === "SIGINT")) {
      Deno.addSignalListener(name, () => end(128 + number));
    }
  }
  return Promise.resolve();
}

/** The ignored signals, one bit each. Deno itself does not tell them. */
function ignoredSignals(): bigint {
  if (Deno.build.os === "windows") return 0n;
  if (Deno.build.os === "linux") {
    const mask = /^SigIgn:\s*([0-9a-f]+)$/m.exec(Deno.readTextFileSync("/proc/self/status"))?.[1];
    return BigInt(`0x${mask ?? "0"}`);
  }
  const args = ["-o", "sigignore=", "-p", String(Deno.pid)];
  let done: Deno.CommandOutput;
  try {
    // `onSignals` needs the answer before the first `await`, so this call uses `outputSync`. It has
    // no time limit, because `outputSync` ignores one.
    done = new Deno.Command("ps", { args, stderr: "null" }).outputSync();
  } catch (error) {
    if (error instanceof Deno.errors.NotFound) return 0n;
    throw error;
  }
  const mask = new TextDecoder().decode(done.stdout).trim();
  return done.success && /^[0-9a-f]+$/i.test(mask) ? BigInt(`0x${mask}`) : 0n;
}
