const id = await dioxus.recv();
for (let frame = 0; frame < 10; frame++) {
  await new Promise((resolve) => requestAnimationFrame(resolve));
  const element = document.getElementById(id);
  if (element !== null && document.activeElement !== element) {
    element.focus();
  }
}
