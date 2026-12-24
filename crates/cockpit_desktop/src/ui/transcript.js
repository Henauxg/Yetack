const classes = await dioxus.recv();
if (!window.agentsCockpitFolds) {
  window.agentsCockpitFolds = true;
  // A folded message scrolled to its end cuts no line: it shows no fade there. A fold, an unfold
  // or a new width moves the end without a scroll event.
  const isMessageClip = (element) =>
    element instanceof Element && element.matches(`.${classes.message_clip}`);
  const markEnd = (clip) => {
    clip.toggleAttribute("data-end", clip.scrollTop + clip.clientHeight >= clip.scrollHeight - 1);
  };
  document.addEventListener("scroll", (event) => {
    if (isMessageClip(event.target)) {
      markEnd(event.target);
    }
  }, { capture: true, passive: true });
  const ends = new ResizeObserver((entries) => entries.forEach((entry) => markEnd(entry.target)));
  const textSelector = `.${classes.clip} > pre, .${classes.message_clip} > .${classes.markdown}`;
  // Where each screen line of the text ends, from the text's top. A table row's cells overlap
  // and count as one line.
  const lineBottoms = (text) => {
    const top = text.getBoundingClientRect().top;
    const bottoms = [];
    const range = document.createRange();
    const walker = document.createTreeWalker(text, NodeFilter.SHOW_TEXT);
    while (walker.nextNode() !== null) {
      range.selectNodeContents(walker.currentNode);
      for (const rect of range.getClientRects()) {
        const last = bottoms.length - 1;
        if (rect.width === 0) {
          continue;
        } else if (last >= 0 && rect.top - top < bottoms[last]) {
          bottoms[last] = Math.max(bottoms[last], rect.bottom - top);
        } else {
          bottoms.push(rect.bottom - top);
        }
      }
    }
    return bottoms;
  };
  // Where the kept last lines start, from the text's top: at the start of the earliest line from
  // which the rest of the text fits in `keptHeight`. Lines are walked from the end.
  const lastLinesTop = (text, height, keptHeight) => {
    const top = text.getBoundingClientRect().top;
    const range = document.createRange();
    const walker = document.createTreeWalker(text, NodeFilter.SHOW_TEXT);
    const nodes = [];
    while (walker.nextNode() !== null) {
      nodes.push(/** @type {Text} */ (walker.currentNode));
    }
    let start = null;
    for (let index = nodes.length - 1; index >= 0; index--) {
      const node = nodes[index];
      // `lastIndexOf` reads a start of -1 as 0 and would find the same break again: the walk ends
      // after 0.
      for (
        let at = node.data.lastIndexOf("\n");
        at >= 0;
        at = at > 0 ? node.data.lastIndexOf("\n", at - 1) : -1
      ) {
        // A break that ends its node starts its line in the next node.
        const [lineNode, lineAt] = at + 1 < node.data.length
          ? [node, at + 1]
          : [nodes[index + 1], 0];
        if (lineNode === undefined || lineNode.data.length === 0) {
          continue;
        }
        range.setStart(lineNode, lineAt);
        range.setEnd(lineNode, lineAt + 1);
        const rect = range.getClientRects()[0];
        if (rect === undefined) {
          continue;
        }
        const lineTop = rect.top - top;
        if (height - lineTop > keptHeight + 1) {
          return start ?? height - keptHeight;
        }
        start = lineTop;
      }
    }
    return start ?? height - keptHeight;
  };
  const measure = (text, height) => {
    const row = text.closest(`.${classes.row}, .${classes.message_row}`);
    if (row === null) {
      return;
    }
    const kept = parseInt(getComputedStyle(row).getPropertyValue(classes.lines_property), 10);
    const last = row.classList.contains(classes.last);
    let hidden;
    let foldHeight;
    if (row.matches(`.${classes.message_row}`)) {
      const bottoms = lineBottoms(text);
      hidden = bottoms.length - kept;
      foldHeight = bottoms[kept - 1];
    } else {
      const lineHeight = parseFloat(getComputedStyle(text).lineHeight);
      hidden = Math.round(height / lineHeight) - kept;
      foldHeight = kept * lineHeight;
      if (last && hidden > 0) {
        const start = lastLinesTop(text, height, foldHeight);
        hidden = Math.round(start / lineHeight);
        foldHeight = height - start;
      }
    }
    if (!(hidden > 0)) {
      delete row.dataset.tall;
      return;
    }
    const clip = text.parentElement;
    clip.style.setProperty("--fold-height", `${Math.ceil(foldHeight)}px`);
    clip.style.setProperty("--full-height", `${Math.ceil(height)}px`);
    row.dataset.tall = "";
    const label = row.querySelector(`.${classes.label}`);
    if (label !== null) {
      const lines = hidden === 1 ? "line" : "lines";
      label.textContent = last ? `Show ${hidden} earlier ${lines}` : `Show ${hidden} ${lines} more`;
    }
  };
  // A height measured again applies at once, before the transition comes back: an unfolded clip
  // that trailed its text would cut its last lines while the window resizes.
  const sizes = new ResizeObserver((entries) => {
    const clips = entries.map((entry) => entry.target.parentElement);
    clips.forEach((clip) => clip.style.setProperty("transition", "none"));
    for (const entry of entries) {
      measure(entry.target, entry.contentRect.height);
    }
    void document.body.offsetHeight;
    clips.forEach((clip) => clip.style.removeProperty("transition"));
    clips.filter(isMessageClip).forEach(markEnd);
  });
  const watch = (node, added) => {
    if (!(node instanceof Element)) {
      return;
    }
    const texts = node.matches(textSelector) ? [node] : node.querySelectorAll(textSelector);
    for (const text of texts) {
      const clip = text.parentElement;
      if (added) {
        sizes.observe(text);
      } else {
        sizes.unobserve(text);
      }
      if (added && isMessageClip(clip)) {
        ends.observe(clip);
      } else if (isMessageClip(clip)) {
        ends.unobserve(clip);
      }
    }
  };
  new MutationObserver((records) => {
    for (const record of records) {
      record.removedNodes.forEach((node) => watch(node, false));
      record.addedNodes.forEach((node) => watch(node, true));
    }
  }).observe(document.body, { childList: true, subtree: true });
  watch(document.body, true);
  // The click that ends a selection in a call's line selects: it leaves the call as it is. The
  // app's own listener sits on its root, below the document, so it never sees that click.
  document.addEventListener("click", (event) => {
    const line = event.target instanceof Element
      ? event.target.closest(`.${classes.call_line}`)
      : null;
    const own = line === null ? null : /** @type {Element} */ (event.target).closest("button, a");
    const selection = document.getSelection();
    if (
      line !== null && own === null && selection !== null && !selection.isCollapsed &&
      line.contains(selection.focusNode)
    ) {
      event.stopPropagation();
    }
  }, true);
}
