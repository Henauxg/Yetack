/// <reference lib="deno.ns" />
import {
  assertEquals,
  loadPageScript,
} from "../../../cockpit_desktop/src/ui/page_script_testing.js";

const { typeOf, goesAsItIs, withRetries, fittedSize } = await loadPageScript(
  new URL("./image_fit.js", import.meta.url),
  "typeOf",
  "goesAsItIs",
  "withRetries",
  "fittedSize",
);

Deno.test("an image's type comes from its bytes", () => {
  const type = (text) => typeOf(Uint8Array.from(text, (character) => character.charCodeAt(0)));

  assertEquals(type("\x89PNG\r\n\x1a\n and more"), "image/png");
  assertEquals(type("\xff\xd8\xff\xe0"), "image/jpeg");
  assertEquals(type("GIF89a"), "image/gif");
  assertEquals(type("RIFF\x04\x00\x00\x00WEBPVP8 "), "image/webp");
  assertEquals(type("RIFF\x04\x00\x00\x00WAVEfmt "), "");
  assertEquals(type("Notes on the tide"), "");
  assertEquals(type(""), "");
});

Deno.test("only an image of a type Claude reads, in its size, goes as it is", () => {
  const limits = { types: ["image/png", "image/jpeg"], max_bytes: 1000, max_pixels: 5000 };
  const goes = (type, size, width, height) => goesAsItIs({ type, size, width, height }, limits);

  assertEquals(goes("image/png", 1000, 50, 100), true);
  assertEquals(goes("image/jpeg", 1001, 50, 100), false);
  assertEquals(goes("image/jpeg", 10, 51, 100), false);
  assertEquals(goes("", 10, 1, 1), false);
});

Deno.test("a file refused at first is read again, up to a limit", async () => {
  let reads = 0;
  const readAt = (success) => () => {
    reads += 1;
    return reads === success ? Promise.resolve("read") : Promise.reject(new Error("refused"));
  };

  assertEquals(await withRetries(readAt(3), 4, 0), "read");
  reads = 0;
  const refused = await withRetries(readAt(5), 4, 0).catch((error) => error.message);
  assertEquals([refused, reads], ["refused", 4]);
});

Deno.test("a large picture is drawn with its longest side at the limit, a small one as it is", () => {
  assertEquals(fittedSize(4000, 3000, 2000), { width: 2000, height: 1500 });
  assertEquals(fittedSize(3000, 4000, 2000), { width: 1500, height: 2000 });
  assertEquals(fittedSize(640, 480, 2000), { width: 640, height: 480 });
  assertEquals(fittedSize(1, 9000, 2000), { width: 1, height: 2000 });
});
