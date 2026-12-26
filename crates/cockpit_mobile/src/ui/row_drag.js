// Drags the rows of a list by their handles, each among those of its group, and sends the row's
// number with that of the row it now stands before.
const list = document.getElementById(await dioxus.recv());
const scroller = list?.closest(".page-scroll");
if (list && scroller) {
  // Past this time, in milliseconds, the app kept the order as it was.
  const LONGEST_ANSWER = 1000;

  let drag = null;
  let frame = 0;

  const moveTo = (row, by) => {
    row.style.transform = by === 0 ? "" : `translateY(${by}px)`;
  };
  // The rows show where the page has them, without a slide from where the drag had them.
  const settle = ({ row, rows }) => {
    list.classList.add("placed");
    for (const each of rows) {
      moveTo(each, 0);
    }
    row.classList.remove("lifted", "landing");
    list.getBoundingClientRect();
    list.classList.remove("placed");
    drag = null;
  };
  const follow = () => {
    frame = 0;
    const { row, rows, boxes, from } = drag;
    const scrolled = scroller.scrollTop;
    const wanted = () => drag.y - drag.startY + scroller.scrollTop - drag.startScroll;
    const isAtEnd = dragWithin(boxes, from, wanted()) !== wanted();
    if (!isAtEnd) {
      scroller.scrollTop += edgeScroll(scroller.getBoundingClientRect(), drag.startY, drag.y);
    }
    const by = dragWithin(boxes, from, wanted());
    drag.to = placeAfter(boxes, from, by);
    movesFor(boxes, from, drag.to).forEach((move, at) => moveTo(rows[at], move));
    moveTo(row, by);
    if (scroller.scrollTop !== scrolled) {
      frame = requestAnimationFrame(follow);
    }
  };
  const drop = async (isKept) => {
    document.removeEventListener("lostpointercapture", giveUp);
    cancelAnimationFrame(frame);
    frame = 0;
    const dropped = drag;
    const { row, rows, boxes, from } = dropped;
    const to = isKept ? dropped.to : from;
    dropped.pointer = null;
    row.classList.add("landing");
    movesFor(boxes, from, to).forEach((move, at) => moveTo(rows[at], move));
    await Promise.allSettled(
      rows.flatMap((each) => each.getAnimations()).map((slide) => slide.finished),
    );
    if (to === from || !row.isConnected) {
      settle(dropped);
      return;
    }
    const placed = new MutationObserver(() => finish());
    const wait = setTimeout(() => finish(), LONGEST_ANSWER);
    const finish = () => {
      placed.disconnect();
      clearTimeout(wait);
      settle(dropped);
    };
    placed.observe(row.parentElement, { childList: true });
    const next = rowAfter(rows, from, to);
    dioxus.send({
      moved: Number(row.dataset.row),
      before: next ? Number(next.dataset.row) : null,
    });
  };
  const giveUp = (event) => {
    if (event.pointerId === drag?.pointer) {
      drop(false);
    }
  };

  list.addEventListener("pointerdown", (event) => {
    const handle = event.target instanceof Element ? event.target.closest(".row-handle") : null;
    if (handle === null || drag !== null || event.button !== 0) {
      return;
    }
    const row = handle.closest("[data-row]");
    const rows = [...row.parentElement.querySelectorAll(":scope > [data-row]")];
    const boxes = rows.map((each) => {
      const { top, bottom } = each.getBoundingClientRect();
      return { top, bottom };
    });
    const from = rows.indexOf(row);
    drag = {
      pointer: event.pointerId,
      row,
      rows,
      boxes,
      from,
      to: from,
      y: event.clientY,
      startY: event.clientY,
      startScroll: scroller.scrollTop,
    };
    handle.setPointerCapture(event.pointerId);
    // The browser sends it after a cancelled pointer too, and to the document alone once the handle
    // left the page.
    document.addEventListener("lostpointercapture", giveUp);
    row.classList.add("lifted");
  });
  list.addEventListener("pointermove", (event) => {
    if (event.pointerId === drag?.pointer) {
      drag.y = event.clientY;
      frame ||= requestAnimationFrame(follow);
    }
  });
  list.addEventListener("pointerup", (event) => {
    if (event.pointerId === drag?.pointer) {
      // The last move may still wait for its frame.
      if (frame !== 0) {
        cancelAnimationFrame(frame);
        follow();
      }
      drop(true);
    }
  });
}
