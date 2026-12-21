const settings = await dioxus.recv();

const asBase64 = (blob) =>
  new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      resolve(url.slice(url.indexOf(",") + 1));
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });

// Android now and then refuses to read a file just picked (`NotReadableError`), and gives the same
// file moments later.
const READS = 4;
const READ_AGAIN_MS = 250;

// The file as an image of the type its bytes tell, with its size, before its pixels are decoded.
// It throws for a file that is no image the web view knows.
const pictureOf = async (file) => {
  const buffer = await withRetries(() => file.arrayBuffer(), READS, READ_AGAIN_MS);
  const type = typeOf(new Uint8Array(buffer, 0, Math.min(12, buffer.byteLength)));
  const blob = new Blob([buffer], { type: type || file.type });
  const element = new Image();
  const url = URL.createObjectURL(blob);
  await new Promise((resolve, reject) => {
    element.onload = resolve;
    element.onerror = () => reject(new Error("no image the web view knows"));
    element.src = url;
  }).catch((error) => {
    URL.revokeObjectURL(url);
    throw error;
  });
  const { naturalWidth: width, naturalHeight: height } = element;
  return { blob, type, size: blob.size, width, height, element, url };
};

const asJpeg = async ({ element, width, height }) => {
  if (width * height > settings.max_decoded_pixels) {
    throw new Error(`${width} by ${height} pixels are too many`);
  }
  const canvas = document.createElement("canvas");
  Object.assign(canvas, fittedSize(width, height, settings.longest_side));
  const context = canvas.getContext("2d");
  // A JPEG has no transparency: its clear pixels would turn black.
  context.fillStyle = "white";
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.imageSmoothingQuality = "high";
  context.drawImage(element, 0, 0, canvas.width, canvas.height);
  const jpeg = await new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", 0.9));
  if (jpeg === null) {
    throw new Error("the canvas made no JPEG");
  }
  return jpeg;
};

const chosen = async () => {
  // Out of the app's root, whose file inputs Dioxus answers itself, with files that hold no bytes.
  const input = document.createElement("input");
  input.id = settings.input_id;
  input.dataset.openedAt = String(performance.now());
  input.type = "file";
  // Every image, since the page turns the types Claude does not read into JPEG.
  input.accept = "image/*";
  input.multiple = true;
  input.hidden = true;
  document.body.append(input);
  const closed = new Promise((resolve) => {
    input.addEventListener("change", resolve);
    input.addEventListener("cancel", resolve);
  });
  input.click();
  await closed;
  const files = Array.from(input.files);
  input.remove();
  return files;
};

// An input is on the page while its chooser is open, and stays there when a web view older than
// Chrome 113 does not say that the user closed it.
const DOUBLE_TAP_MS = 1000;
const open = document.getElementById(settings.input_id);
const isDoubleTap = open !== null &&
  performance.now() - Number(open.dataset.openedAt) < DOUBLE_TAP_MS;
let files = [];
if (!isDoubleTap) {
  // Its script still waits for the chooser it opened.
  open?.dispatchEvent(new Event("cancel"));
  open?.remove();
  files = await chosen();
}
if (files.length > 0) {
  dioxus.send({ type: "reading" });
}
for (const file of files) {
  try {
    const picture = await pictureOf(file);
    const image = goesAsItIs(picture, settings) ? picture.blob : await asJpeg(picture);
    URL.revokeObjectURL(picture.url);
    const data = await asBase64(image);
    dioxus.send({ type: "image", name: file.name, media_type: image.type, data });
  } catch (error) {
    dioxus.send({ type: "unreadable", name: file.name, reason: String(error) });
  }
}
dioxus.send({ type: "done" });
