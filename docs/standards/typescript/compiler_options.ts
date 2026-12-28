/**
 * Fails the type check if `deno.json` lacks one of the options that README.md asks for. Each error
 * expected below comes from one option, and TypeScript reports an expected error that is missing.
 */

const names: readonly string[] = [];

// @ts-expect-error: deno.json needs "noUncheckedIndexedAccess": true in "compilerOptions"
export const first: string = names[0];

// @ts-expect-error: deno.json needs "exactOptionalPropertyTypes": true in "compilerOptions"
export const options: { readonly name?: string } = { name: undefined };

// @ts-expect-error: deno.json needs "noImplicitReturns": true in "compilerOptions"
export function sign(count: number): number | undefined {
  if (count > 0) return 1;
}

export function size(name: "small" | "big"): number {
  let found = 0;
  switch (name) {
    // @ts-expect-error: deno.json needs "noFallthroughCasesInSwitch": true in "compilerOptions"
    // deno-lint-ignore no-fallthrough -- the option must report it
    case "big":
      found += 1;
    case "small":
      found += 1;
  }
  return found;
}

// @ts-expect-error: deno.json needs "noUnusedParameters": true in "compilerOptions"
// deno-lint-ignore no-unused-vars -- the option must report it
export function ignore(unused: string): void {
  // @ts-expect-error: deno.json needs "noUnusedLocals": true in "compilerOptions"
  // deno-lint-ignore no-unused-vars -- the option must report it
  const local = 1;
}

// @ts-expect-error: deno.json must not turn off "strict" in "compilerOptions"
export const missing: string = null;
