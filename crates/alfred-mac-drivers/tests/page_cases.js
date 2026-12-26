// Cases for page.js, run inside a real page by page_dom.rs. page.js is in scope.
let ids = 0;
const sleep = ms => new Promise(r => setTimeout(r, ms));
const settled = async id => { for (; ;) { const v = check(id); if (v !== 'wait') return JSON.parse(v); await sleep(30) } };
/// Runs an action and waits for its report, as page.rs does.
const act = async (f, ...args) => { const id = ++ids, r = f(...args, id); return r.go ? { did: r.say, ...await settled(id) } : r };
const eq = (got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) throw new Error('got ' + JSON.stringify(got) + ', want ' + JSON.stringify(want)) };
const has = (got, ...parts) => { const t = typeof got === 'string' ? got : JSON.stringify(got); for (const p of parts) if (!t.includes(p)) throw new Error('no ' + JSON.stringify(p) + ' in ' + t) };
const hasnt = (got, part) => { const t = typeof got === 'string' ? got : JSON.stringify(got); if (t.includes(part)) throw new Error('unwanted ' + JSON.stringify(part) + ' in ' + t) };
const $ = q => document.querySelector(q);
/// The number of the control whose line has all `parts`.
const ref = (...parts) => { const s = snapshot(), l = s.controls.find(c => parts.every(p => c.includes(p))); if (!l) throw new Error('no control ' + parts + ' in\n' + s.controls.join('\n')); return /^\[\d+\]/.exec(l)[0] };

const cases = {
  async 'controls show their state'() {
    document.body.innerHTML = `<label>Size <select id=s><option>Small<option selected>Large</select></label>
      <input type=checkbox checked> Eggs <br><input type=checkbox> Milk<br>
      <input placeholder=Name value=Bruce><input aria-label=Empty><button disabled>Send</button>
      <button aria-expanded=false>Menu</button><input type=password value=hunter2 aria-label=Secret>
      <input autocomplete=cc-number value=4111 aria-label=Card><details><summary>More</summary>hidden words</details>`;
    const c = snapshot().controls.join('\n');
    has(c, 'select "Size" = "Large" of 2 options: "Small", "Large"', 'input[checkbox] "Eggs" (checked)', 'input[checkbox] "Milk" (not checked)',
      'input[text] "Name" = "Bruce"', '"Empty" (empty)', 'button "Send" (disabled)', 'button "Menu" (closed)', 'input[password] "Secret" (filled)', '"Card" (filled)', 'summary "More" (closed)');
    hasnt(send(snapshot()), 'hunter2'); hasnt(send(snapshot()), '4111'); hasnt(snapshot().text, 'hidden words');
  },
  async 'same names are told apart and a vague name is refused'() {
    document.body.innerHTML = `<table><tr><td>Milk<td><button id=m>Add</button><tr><td>Eggs<td><button id=e>Add</button></table>`;
    let hit = ''; document.querySelectorAll('button').forEach(b => b.onclick = () => { hit = b.id });
    has(snapshot().controls.join('\n'), 'button "Add" near "Milk"', 'button "Add" near "Eggs"');
    has(snapshot().screen, 'Eggs | [1] Add');
    eq(click('Add', 1).err, 'many'); has(click('Add', 1).say, '"Add" near "Milk"');
    await act(click, 'Add Eggs'); eq(hit, 'e');
    await act(click, ref('Milk')); eq(hit, 'm');
  },
  async 'a click is a whole pointer sequence at the centre'() {
    document.body.innerHTML = '<div style="height:3000px"></div><button id=b style="width:100px;height:40px"><span>Go</span></button><p id=out></p>';
    const seen = [];
    for (const t of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) $('#b').addEventListener(t, e => { seen.push(t); if (t === 'click') { const r = $('#b').getBoundingClientRect(); eq([Math.round(e.clientX - r.left), Math.round(e.clientY - r.top)], [50, 20]); $('#out').textContent = 'Went' } });
    const r = await act(click, 'Go');
    eq(seen, ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']); eq(active(), $('#b'));
    has(r, "Clicked 'Go'", 'New on the page: \\"Went\\"');
  },
  async 'a click that does nothing says so'() {
    document.body.innerHTML = '<button>Dead</button>';
    has(await act(click, 'Dead'), 'Nothing on the page changed', '"same":true');
  },
  async 'what lies on top is named and not clicked through'() {
    document.body.innerHTML = `<button id=b>Buy</button><p>Shop text</p><div id=c style="position:fixed;inset:0;background:#fff">We use cookies <p id=x style="cursor:pointer">Accept</p></div>`;
    let hit = 0; $('#b').onclick = () => hit++; $('#x').addEventListener('click', () => $('#c').remove());
    const s = snapshot(); has(s.front, 'We use cookies'); has(s.controls[0], '"Accept"'); has(s.controls[1], '"Buy" (covered');
    const r = click('Buy', 1); eq([r.err, hit], ['covered', 0]); has(r.say, 'We use cookies');
    has(await act(click, 'Accept'), 'What was in front of the page is closed');
    await act(click, 'Buy'); eq(hit, 1);
  },
  async 'a fixed app frame is not a pop-up'() {
    document.body.innerHTML = '<div style="position:fixed;inset:0"><h1>Mail</h1><p>Inbox</p></div>';
    eq(snapshot().front, '');
  },
  async 'a number whose element changed is an error'() {
    document.body.innerHTML = '<ul><li><button>One</button><li><button>Two</button></ul>';
    const n = ref('Two'), [a, b] = document.querySelectorAll('button');
    b.textContent = 'Delete all'; eq(click(n, 1), { err: 'moved', say: 'Two' });
    b.outerHTML = '<button id=new>Two</button>'; let hit = 0; $('#new').onclick = () => hit++; // drawn again: found by its name
    await act(click, n); eq(hit, 1);
    $('#new').remove(); eq(click(n, 1).err, 'moved'); eq(click('[99]', 1).err, 'none');
  },
  async 'typing sends keys and the field is read back'() {
    document.body.innerHTML = '<input id=q role=combobox aria-label=City><ul id=l></ul><input id=n aria-label=Next value=old>';
    const keys = []; $('#q').onkeydown = e => keys.push(e.key);
    $('#q').oninput = e => setTimeout(() => { $('#l').innerHTML = '<li role=option>' + e.target.value + 'is</li>' }, 200);
    const r = await act(type, 'City', 'Par', false, false);
    eq([keys, $('#q').value], [['P', 'a', 'r'], 'Par']); has(r, 'The field now has = \\"Par\\"', 'New on the page: \\"Paris\\"');
    await act(type, 'Next', 'new', false, false); eq($('#n').value, 'new');
    await act(type, 'Next', 'er', false, true); eq($('#n').value, 'newer');
    await act(type, 'City', '', false, false); eq($('#q').value, '');
  },
  async 'the page may take a key itself, and a value it refuses is reported'() {
    document.body.innerHTML = '<input id=q aria-label=Digits><input type=date aria-label=Day>';
    $('#q').onkeydown = e => { if (!/\d/.test(e.key)) e.preventDefault() };
    has(await act(type, 'Digits', 'a1b2', false, false), 'The field now has = \\"12\\"');
    has(await act(type, 'Day', '2026-12-31', false, false), '2026-12-31');
    has(await act(type, 'Day', 'tomorrow', false, false), 'The field now has (empty)');
  },
  async 'an editor is typed into, not wiped'() {
    document.body.innerHTML = '<div id=e contenteditable aria-label=Note><p>Hello</p></div>';
    let inputs = 0; $('#e').addEventListener('input', () => inputs++);
    await act(type, 'Note', ' world', false, true); eq(norm($('#e').innerText), 'Hello world'); if (!inputs) throw new Error('no input event');
    await act(type, 'Note', 'New', false, false); eq(norm($('#e').innerText), 'New');
  },
  async 'Enter submits like a person: the page first, then the default button'() {
    document.body.innerHTML = '<form><input aria-label=A><button name=go>Go</button></form><input aria-label=B><input aria-label=C>';
    let by = ''; $('form').onsubmit = e => { e.preventDefault(); by = e.submitter && e.submitter.name };
    await act(type, 'A', 'x', true, false); eq(by, 'go');
    let got = 0; const [, b] = document.querySelectorAll('input'); b.onkeydown = e => { if (e.key === 'Enter') { got++; e.preventDefault() } };
    eq([(await act(type, 'B', 'x', true, false)).enter, got], [false, 1]);
    eq((await act(type, 'C', 'x', true, false)).enter, true); // nobody listened: page.rs presses the real key
  },
  async 'passwords, files, ticks and disabled fields are refused'() {
    document.body.innerHTML = '<label>Pass<input type=password></label><input autocomplete=current-password aria-label=Shown><input type=file aria-label=Up><input type=checkbox aria-label=Tick><input readonly aria-label=Fixed><button>Search</button>';
    eq(['Pass', 'Shown', 'Fixed', 'Search', ref('"Tick"'), ref('"Up"')].map(t => type(t, 'x', false, false, 1).err), ['password', 'password', 'disabled', 'none', 'nofield', 'file']);
    eq(click('Up', 1).err, 'file'); eq($('input').value, '');
  },
  async 'a list takes one of its options'() {
    document.body.innerHTML = '<label>Pick<select><option>None<option value=2>Option 2</select></label>'; let ch = 0; $('select').onchange = () => ch++;
    has(await act(type, 'Pick', 'option 2', false, false), "Chose 'Option 2'", 'The field now has = \\"Option 2\\"'); eq([ch, $('select').value], [1, '2']);
    eq(type('Pick', 'Atlantis', false, false, 1), { err: 'nooption', say: 'None, Option 2' }); eq(click('Pick', 1).err, 'select');
  },
  async 'a hidden checkbox is worked through its label'() {
    document.body.innerHTML = '<label><input type=checkbox style="position:absolute;opacity:0;width:1px;height:1px"><b>Agree</b></label>';
    const n = ref('"Agree"', 'not checked'); has(await act(click, n), 'It is now: checked'); eq($('input').checked, true);
  },
  async 'shadow roots and frames are read and clicked'() {
    document.body.innerHTML = '<x-a></x-a><iframe style="margin:30px;width:300px;height:100px"></iframe>';
    const r = $('x-a').attachShadow({ mode: 'open' }); r.innerHTML = '<button>In shadow</button><slot></slot>'; let hit = '';
    r.querySelector('button').onclick = () => { hit += 's' };
    const d = $('iframe').contentDocument; d.body.innerHTML = '<p>Frame words</p><button>In frame</button><input aria-label=Inner>'; d.querySelector('button').onclick = () => { hit += 'f' };
    has(snapshot().screen, 'Frame words', 'In shadow');
    await act(click, 'In shadow'); await act(click, 'In frame'); eq(hit, 'sf');
    await act(type, 'Inner', 'deep', false, false); eq(d.querySelector('input').value, 'deep');
  },
  async 'the screen text follows the scroll position'() {
    document.body.innerHTML = Array.from({ length: 60 }, (_, i) => `<h2>Part ${i}</h2><p style="height:200px">Words ${i}.</p>`).join('');
    W.scrollTo(0, 0); let s = snapshot(); has(s.screen, '## Part 0'); hasnt(s.screen, 'Part 40'); has(s.at, '1 of ');
    has(await act(find, 'part 40'), 'Went to the heading \\"Part 40\\" (place 1 of 1'); s = snapshot(); has(s.screen, '## Part 40', 'Words 40.'); hasnt(s.screen, 'Part 0\n');
    await act(scroll, 'bottom'); has(snapshot().screen, 'Words 59.'); eq(scroll('down', 1).err, 'end'); await act(scroll, 'top'); has(snapshot().screen, 'Words 0.');
    eq(find('nowhere', 1).err, 'notext');
  },
  async 'find goes to a heading before a menu, then to the next place'() {
    document.body.innerHTML = '<nav><a href="#t">Teams</a></nav><p>All teams here</p><h2 id=t>Teams</h2>';
    has(await act(find, 'teams'), 'the heading', 'place 1 of 3'); has(await act(find, 'teams'), 'All teams here'); has(await act(find, 'teams'), 'place 3 of 3');
  },
  async 'a pane that scrolls is scrolled'() {
    document.body.innerHTML = '<div id=p style="height:300px;overflow:auto">' + Array.from({ length: 50 }, (_, i) => `<p style="height:60px;margin:0"><button>Row ${i}</button></p>`).join('') + '</div>';
    $('#p').style.height = W.innerHeight * .9 + 'px'; hasnt(snapshot().screen, 'Row 49'); await act(scroll, 'bottom'); has(snapshot().screen, 'Row 49');
  },
  async 'hover shows what :hover rules and scripts show'() {
    document.body.innerHTML = '<style>.c{display:none}.f:hover .c{display:block}</style><div class=f><img alt=One width=80 height=80><p class=c>name: user1</p></div><div class=f><img alt=Two width=80 height=80><p class=c>name: user2</p></div>';
    let over = 0; document.querySelectorAll('.f')[1].addEventListener('mouseenter', () => over++);
    has(await act(hover, ref('"Two"')), 'New on the page: \\"name: user2\\"'); eq(over, 1); hasnt(snapshot().screen, 'user1');
    await act(hover, ref('"One"')); has(snapshot().screen, 'user1'); hasnt(snapshot().screen, 'user2');
  },
  async 'wait ends when the words come or go'() {
    document.body.innerHTML = '<p id=l>Loading</p>'; setTimeout(() => { $('#l').textContent = 'Hello' }, 400);
    has(await act(wait, 'hello', false, 5), 'It is on the page now'); setTimeout(() => $('#l').remove(), 200);
    has(await act(wait, 'Hello', true, 5), 'gone'); const t = now(); has(await act(wait, 'never', false, 0.5), '"failed":true'); if (now() - t > 1500) throw new Error('slow');
  },
  async 'a place on the screen is found without doing anything'() {
    document.body.innerHTML = '<div style="height:3000px"></div><button id=b style="width:100px;height:40px">Go</button><iframe style="margin:30px;width:300px;height:100px"></iframe>';
    let hit = 0; $('#b').onclick = () => hit++; const d = $('iframe').contentDocument; d.body.innerHTML = '<button>In frame</button>';
    const bar = W.outerHeight - W.innerHeight, p = locate('Go'), r = $('#b').getBoundingClientRect();
    eq([p.name, p.kind, p.x, p.y, p.w, p.h, hit], ['Go', 'button', W.screenX + r.left, W.screenY + bar + r.top, 100, 40, 0]);
    if (r.top < 0 || r.bottom > W.innerHeight) throw new Error('not scrolled to');
    const f = locate('In frame'), i = $('iframe').getBoundingClientRect(), b = d.querySelector('button').getBoundingClientRect();
    eq([f.x, f.y], [W.screenX + i.left + $('iframe').clientLeft + b.left, W.screenY + bar + i.top + $('iframe').clientTop + b.top]);
    eq(locate('nowhere').err, 'none');
  },
  async 'a word that is also a tag name is text first'() {
    document.body.innerHTML = '<video width=50 height=50></video><button id=b>Video</button>'; let hit = 0; $('#b').onclick = () => hit++;
    await act(click, 'video'); eq(hit, 1); eq(click('#nope', 1).err, 'none'); await act(click, '#b'); eq(hit, 2);
  },
  async 'transparent text is not on the screen'() {
    document.body.innerHTML = '<p>Page</p><div style="opacity:0"><p>Old pop-up</p><button>Close</button></div>';
    const s = snapshot(); eq([s.screen, s.controls.length], ['Page', 0]);
  },
  async 'a link meant for a new tab keeps its target'() {
    document.body.innerHTML = '<a href="#here" target=_blank>Out</a>'; let t = '';
    $('a').addEventListener('click', e => { t = $('a').target; e.preventDefault() });
    await act(click, 'Out'); eq([t, $('a').target], ['_self', '_blank']);
  },
};
const runCases = async only => {
  const out = [];
  for (const [n, f] of Object.entries(cases)) {
    if (only && !n.includes(only)) continue;
    scrollTo(0, 0); A.find = null; A.over = [];
    try { await f(); out.push('ok ' + n) } catch (e) { out.push('FAILED ' + n + ': ' + (e && e.message || e)) }
  }
  document.body.innerHTML = '';
  return out;
};
