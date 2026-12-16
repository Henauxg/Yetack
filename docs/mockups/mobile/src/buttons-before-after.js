page('Buttons, before and after', 'Left: round 2, where most controls were drawn as tall as their 48 px touch area. Middle: round 3. Right: round 3 with its touch areas, teal where they reach 48 by 48 px, amber where a neighbour or a stacked row keeps them smaller. Both columns use the round\'s own style sheet, at 1x.');
const R2 = { // round 2's markup where it differs
  seg: (a, on) => `<span class="segmented">${a.map((x, k) => `<span class="segment ${k === on ? 'chosen' : ''}" style="flex:1">${x}</span>`).join('')}</span>`,
  stop: '<span class="hit"><span class="pill"><span class="stop-square"></span>Stop</span></span>',
  sel: `<span class="selection-bar" style="position:relative;display:inline-flex"><span style="min-height:48px">${i('copy', 16)}Copy</span><span class="hl" style="min-height:48px">${i('reply', 18)}Reply</span><span style="min-height:48px">Select all</span></span>`,
};
const pad = (h, st = '') => `<div style="padding:10px 12px;${st}">${h}</div>`;
const rows = [
  ['File switch', 'frames 22 to 24', pad(R2.seg(['Diff', 'Whole file', 'Preview'], 1)), pad(seg(['Diff', 'Whole file', 'Preview'], 1))],
  ['Approval', 'frames 26, 27. Allow first', pad(`<div class="card-actions stretch">${btn('Deny')}${btn('Allow once', 'primary')}</div>`), pad(`<div class="card-actions stretch">${btn('Allow once', 'primary')}${btn('Deny')}</div>`)],
  ['Plan answers', '', ...Array(2).fill(pad(`<div class="card-actions column">${btn('Yes, accept edits', 'primary')}${btn('Yes, ask before edits')}${btn('No, keep planning', 'quiet')}</div>`))],
  ['Text selection menu', 'frame 31', pad(R2.sel), pad(`<span class="selb" style="position:relative"><b>Copy</b><b class="hl">${i('reply', 16)}Reply</b><b>Select all</b></span>`)],
  ['Status and list filters', '', ...Array(2).fill(filters({ on: 'needs-you' }))],
  ['File search and filters', 'frames 19 to 21', `<div style="padding:8px 12px 4px"><div class="text-field" style="color:var(--dim)">${i('search', 18)}Find a file</div></div><div class="filter-row">${['All', 'Changed 3', 'Read 2'].map((t, k) => hit(t, 'plain ' + (k ? '' : 'on'))).join('')}</div>`, treeHead(0)],
  ['File rows', 'frames 19 to 21', ...Array(2).fill(tr(0, 'src', { dir: 1, open: 1 }) + tr(1, 'harbour.rs', { c: 'changed', diff: [4, 3], g: 'M' }) + tr(1, 'lib.rs', { read: 1 }))],
  ['Tool calls and their Stop', '', ...[R2.stop, hit('<span class="stop-square"></span>Stop', 'stop')].map((s) => pad(`<div class="chat" style="padding:0"><div class="step step-done step-call linked-below"><span class="step-dot"></span><div class="tool-head"><span class="tool-name">Edit</span>${path('tz.rs', 6, 2)}<span class="chev">${i('chevronright', 16)}</span></div></div><div class="step step-running step-call"><span class="step-dot"></span><div class="tool-head"><span class="tool-name">Bash</span>${desc('cargo test')}<span class="running-word">running</span><span class="spacer"></span>${s}</div></div></div>`))],
  ['Composer', '', ...Array(2).fill(composer({ text: 'Also cover the March night' }))],
  ['When Claude reads it', '', pad(R2.seg(['At its next step', 'After this turn'], 0).replace('class="segmented"', 'class="segmented" style="display:flex"')), pad(seg(['At its next step', 'After this turn'], 0, 'display:flex'))],
  ['Waiting message, quote', '', ...Array(2).fill(pad(waitRow('After this turn', 'Then update the changelog.', { after: 1 }) + qrow(1, 'caches it at start-up', 'Compute it per timestamp.')))],
  ['Question tabs and options', '', ...Array(2).fill(pad(`<div class="question-tabs" style="margin:0 0 10px"><span class="question-tab current">Pages</span><span class="question-tab">Tests</span></div><div class="option-list">${opt('SVG only', 'Drop the canvas code', { on: 1 })}${opt('Canvas only')}</div>`))],
  ['Sheet rows and effort', 'frame 42', ...Array(2).fill(`<div style="background:var(--panel)"><div class="mi chosen"><span class="grow">Opus</span>${i('check', 18)}</div><div class="mi"><span class="grow">Sonnet</span></div><div class="effort-row">${['Low', 'Med', 'High', 'XHigh', 'Max'].map((m) => `<span class="effort ${m === 'High' ? 'chosen' : ''}">${m}</span>`).join('')}</div></div>`)],
  ['Terminal tabs and keys', '', ...Array(2).fill(termTabs() + '<div style="height:26px"></div>' + termKeys('Ctrl'))],
  ['Top bar', '', ...Array(2).fill(agentBar({ right: [tap('copy'), tap('vdots')] }))],
];
document.body.insertAdjacentHTML('beforeend', `<div class="grid" style="display:block"><table class="ba"><tr><th></th><th>Round 2</th><th>Round 3</th><th>Round 3, touch areas</th></tr>${rows.map((r, k) => `<tr><td class="nm">${r[0]}<span>${r[1]}</span><span data-sizes="${k}"></span></td><td><div class="box" data-h="${k}-2"></div></td><td><div class="box" data-h="${k}-3"></div></td><td><div class="box" data-h="${k}-4"></div></td></tr>`).join('')}</table></div>`);
const mount = (k, n, html) => { const host = document.querySelector(`[data-h="${k}-${n}"]`); const sh = host.attachShadow({ mode: 'open' }); sh.innerHTML = `<style>${n === 2 ? R2CSS : R3CSS}\n.phone{width:412px!important;height:auto!important;margin:0!important;outline:0!important;border-radius:10px!important;box-shadow:none!important;overflow:visible!important}</style><div class="phone">${html}</div>`; return sh.querySelector('.phone'); };
setTimeout(() => {
  rows.forEach((r, k) => { mount(k, 2, r[2]); mount(k, 3, r[3]); mount(k, 4, r[3]); });
  setTimeout(() => rows.forEach((r, k) => {
    const P = document.querySelector(`[data-h="${k}-4"]`).shadowRoot.querySelector('.phone'), b = P.getBoundingClientRect();
    // Room above and below, as the controls have in their screens.
    const A = areas(P, { left: b.left, right: b.right, top: b.top - 14, bottom: b.bottom + 14 });
    const h = (n) => { const q = document.querySelector(`[data-h="${k}-${n}"]`).shadowRoot; return [...new Set([...q.querySelectorAll(CONTROLS + ',.selection-bar>span')].map((e) => Math.round(e.getBoundingClientRect().height)))].sort((x, y) => x - y).join(', '); };
    document.querySelector(`[data-sizes="${k}"]`).textContent = `drawn ${h(2)} px, now ${h(3)} px`;
    for (const a of A) { const ok = a.R - a.L > 47.5 && a.B - a.T > 47.5; P.insertAdjacentHTML('beforeend', `<div class="touchbox ${ok ? '' : 'small'}" style="left:${a.L - b.left}px;top:${a.T - b.top}px;width:${a.R - a.L}px;height:${a.B - a.T}px"></div>`); }
  }), 300);
}, 100);
