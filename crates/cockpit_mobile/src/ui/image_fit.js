// What the page does with an image the user attaches, apart from the page: `attachments.rs` puts
// this file in front of `pick_images.js`, in one script, and `image_fit_test.js` tests it.
// deno-lint-ignore-file no-unused-vars

// The type a file's first bytes tell, whatever its name says. "": none of those Claude reads.
const typeOf = (bytes) => {
  const text = String.fromCharCode(...bytes.slice(0, 12));
  if (text.startsWith("\x89PNG\r\n")) return "image/png";
  if (text.startsWith("\xff\xd8\xff")) return "image/jpeg";
  if (text.startsWith("GIF8")) return "image/gif";
  if (text.startsWith("RIFF") && text.slice(8) === "WEBP") return "image/webp";
  return "";
};

// Whether the image goes as it is: a type Claude reads, in a size worth sending. Any other becomes
// a JPEG.
const goesAsItIs = (image, { types, max_bytes, max_pixels }) =>
  types.includes(image.type) && image.size <= max_bytes &&
  image.width * image.height <= max_pixels;

// What `read` gives, tried up to `times`, with a longer wait after each failure.
const withRetries = async (read, times, waitMs) => {
  for (let attempt = 1;; attempt += 1) {
    try {
      return await read();
    } catch (error) {
      if (attempt === times) {
        throw error;
      }
      await new Promise((resolve) => setTimeout(resolve, waitMs * attempt));
    }
  }
};

// The size the JPEG is drawn at: the picture's own, or with its longest side at `longest`.
const fittedSize = (width, height, longest) => {
  const scale = Math.min(1, longest / Math.max(width, height));
  return {
    width: Math.max(1, Math.round(width * scale)),
    height: Math.max(1, Math.round(height * scale)),
  };
};
