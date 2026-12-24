const [id, revealed] = await dioxus.recv();
const element = document.getElementById(id);
if (element !== null) {
  element.scrollIntoView({ block: "nearest" });
  element.classList.remove(revealed);
  void element.offsetWidth;
  element.classList.add(revealed);
  element.addEventListener("animationend", () => element.classList.remove(revealed), {
    once: true,
  });
}
