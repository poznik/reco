// Проверка макетов в настоящем Edge без установки пакетов: node prototype/ui/check.mjs [папка для снимков]
// Все страницы и ситуации в двух темах и трёх ширинах: ошибки, сеть, вылезающие элементы, контраст. Затем нажатия, тоже во всех темах и ширинах.
import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url)), shots = process.argv[2];
if (shots) mkdirSync(shots, { recursive: true });
const EDGE = process.env.EDGE || 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe';
const prof = mkdtempSync(join(tmpdir(), 'reco-ui-'));
const edge = spawn(EDGE, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${prof}`, '--no-first-run', '--disable-background-timer-throttling', '--disable-renderer-backgrounding', '--disable-backgrounding-occluded-windows', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const wsUrl = await new Promise((ok, no) => { let b = ''; edge.on('error', no); edge.stderr.on('data', d => { b += d; const m = b.match(/ws:\/\/\S+/); if (m) ok(m[0]); }); });
const ws = new WebSocket(wsUrl); await new Promise(r => { ws.onopen = r; });
let id = 0; const waits = new Map(), seen = new Map();
ws.onmessage = e => { const m = JSON.parse(e.data); if (m.id) { waits.get(m.id)(m.result ?? m); waits.delete(m.id); } else if (m.sessionId) seen.get(m.sessionId)?.push(m); };
const send = (method, params = {}, sessionId) => new Promise(r => { waits.set(++id, r); ws.send(JSON.stringify({ id, method, params, sessionId })); });
const sleep = ms => new Promise(r => setTimeout(r, ms));

async function open(file, w, h, newWindow = false) {
  const { targetId } = await send('Target.createTarget', { url: 'about:blank', newWindow });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  const c = (m, p) => send(m, p, sessionId), events = []; seen.set(sessionId, events);
  for (const d of ['Page', 'Runtime', 'Log', 'Network']) await c(d + '.enable');
  await c('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: 1, mobile: false });
  await c('Page.navigate', { url: pathToFileURL(here).href + '/' + file });
  const run = async js => { const r = await c('Runtime.evaluate', { expression: js, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; };
  /* Ждём готовую страницу, а не время: так быстрее и не зависит от загрузки компьютера */
  for (let i = 0; i < 200 && !await run(`document.readyState === 'complete' && location.protocol === 'file:' && !!document.body.innerText.trim()`).catch(() => false); i++) await sleep(25);
  await sleep(file.startsWith('index') ? 1500 : 120);
  return {
    run,
    /* Настоящая мышь: элемент должен быть виден и не перекрыт. at — доля ширины элемента */
    tap: async (sel, at = .5) => {
      const p = await run(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); if (!e) return 'нет элемента'; const r = e.getBoundingClientRect(), x = r.left + r.width * ${at}, y = r.top + r.height / 2, t = document.elementFromPoint(x, y); return t && (e.contains(t) || t.contains(e) && t.dataset.act) ? [x, y] : 'перекрыт или за краем'; })()`);
      if (typeof p === 'string') throw new Error(`${sel}: ${p}`);
      for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) await c('Input.dispatchMouseEvent', { type, x: p[0], y: p[1], button: type === 'mouseMoved' ? 'none' : 'left', clickCount: type === 'mouseMoved' ? 0 : 1 });
    },
    key: async key => { for (const type of ['rawKeyDown', 'keyUp']) await c('Input.dispatchKeyEvent', { type, key, code: key, windowsVirtualKeyCode: { ArrowLeft: 37, ArrowRight: 39 }[key] }); },
    shot: async name => { const { data } = await c('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(shots, name + '.png'), Buffer.from(data, 'base64')); },
    problems: () => events.flatMap(e => e.method === 'Runtime.exceptionThrown' ? ['ошибка: ' + (e.params.exceptionDetails.exception?.description || '').split('\n')[0]]
      : e.method === 'Log.entryAdded' && e.params.entry.level === 'error' ? ['ошибка: ' + e.params.entry.text]
        : e.method === 'Network.requestWillBeSent' && !/^(file|data|about|blob):/.test(e.params.request.url) ? ['внешняя загрузка: ' + e.params.request.url] : []),
    close: () => seen.delete(sessionId) && send('Target.closeTarget', { targetId }),
  };
}

const LAYOUT = `(() => {
  const bad = new Set(), W = innerWidth;
  if (document.documentElement.scrollWidth > W + 1) bad.add('страница шире окна: ' + document.documentElement.scrollWidth);
  const parse = s => { const m = s.match(/[\\d.]+/g).map(Number), k = s.startsWith('color(') ? 255 : 1; return [m[0] * k, m[1] * k, m[2] * k, m[3] ?? 1]; };
  const over = (a, b) => [0, 1, 2].map(i => a[i] * a[3] + b[i] * (1 - a[3])).concat(1);
  const lum = c => { const f = c.slice(0, 3).map(v => { v /= 255; return v <= .03928 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4; }); return .2126 * f[0] + .7152 * f[1] + .0722 * f[2]; };
  const back = e => { const st = []; for (let n = e; n; n = n.parentElement) { const s = getComputedStyle(n); if (s.backgroundImage.includes('gradient')) return null; const c = parse(s.backgroundColor); if (c[3] > 0) st.push(c); if (c[3] === 1) break; } return st.reverse().reduce((b, c) => over(c, b), [255, 255, 255, 1]); };
  for (const e of document.querySelectorAll('body *')) {
    const r = e.getBoundingClientRect(); if (!r.width || !r.height || e.closest('svg, script') || getComputedStyle(e).visibility === 'hidden') continue;
    const name = (e.className || e.tagName) + ' «' + (e.textContent || '').trim().slice(0, 32) + '»';
    if ((r.right > W + 1 || r.left < -1) && !e.closest('.scroller, .thumb')) bad.add('за краем окна: ' + name);
    if (e.matches('.btn, .nav-item, .seg button') && e.scrollWidth > e.clientWidth + 1) bad.add('текст не помещается: ' + name);
    if ([...e.childNodes].some(n => n.nodeType === 3 && n.data.trim()) && !e.matches(':disabled, option') && !e.closest(':disabled, [style*="opacity"]')) {
      const s = getComputedStyle(e), b = back(e); if (!b) continue;
      const f = over(parse(s.color), b), a = lum(f), c = lum(b), k = (Math.max(a, c) + .05) / (Math.min(a, c) + .05), px = parseFloat(s.fontSize), big = px >= 24 || (px >= 18.6 && +s.fontWeight >= 600);
      if (k < (big || e.matches('.ic') ? 3 : 4.5) - .05) bad.add('контраст ' + k.toFixed(2) + ': ' + name);
    }
  }
  return [...bad];
})()`;

const views = [];
for (const d of 'abc') {
  for (const c of ['', 'search', 'nothing', 'select', 'empty']) views.push(`${d}.html?case=${c}`);
  if (d === 'a') for (const c of ['update', 'upd-load', 'upd-wait', 'upd-fail', 'person']) views.push(`a.html?case=${c}`);
  for (const c of ['', 'rec', 'ending', 'work', 'err', 'silent', 'untitled', 'noaudio', 'crowd', 'nosplit', 'glued', 'torn', ...(d === 'a' ? ['voices'] : [])]) views.push(`${d}.html?view=meeting&case=${c}`);
}
for (const c of ['rec', 'idle', 'work', 'help', 'two', 'silent', 'ending', 'quiet', 'toast', 'update']) views.push(`tray.html?case=${c}`);
for (const c of ['rec', 'untitled', 'edit', 'nocal', 'paused', 'silent', 'two', 'ending', 'hidden']) for (const f of ['bar', 'row', 'card']) views.push(`widget.html?case=${c}&form=${f}`);
for (const c of ['idle', 'start', 'tight']) views.push(`widget.html?case=${c}`);
for (const c of ['talk', 'hush', 'paused', 'ending', 'off']) for (const u of ['call', 'doc', 'code']) views.push(`live.html?case=${c}&under=${u}`);
for (const m of ['type', 'word', 'full']) views.push(`live.html?set=1&show=${m}`);
for (const s of ['apps', 'sound', 'text', 'voices', 'cal', 'keep', 'hooks']) for (const c of ['', 'err']) views.push(`settings.html?s=${s}&case=${c}`);
views.push('settings.html?s=voices&who=' + encodeURIComponent('Марина Осокина'));
for (const c of ['none', 'offer', 'ready', 'load', 'wait', 'fail']) views.push(`settings.html?s=upd&case=upd-${c}`);
for (const v of 'abv') for (const c of ['', 'edit', 'err']) views.push(`summary.html?v=${v}&case=${c}`);
for (const v of ['now', 'a', 'b', 'a&card=2', 'b&open=1']) views.push(`voices.html?v=${v}`);
for (const s of [1, 2, 3, 4, 5]) for (const c of ['', 'empty']) views.push(`setup.html?step=${s}&case=${c}`);
for (const i of ['coral', 'ice', 'lime']) views.push(`logo.html?ink=${i}`);

/* ONLY=widget оставляет только страницы, в имени которых есть это слово */
const fits = f => !process.env.ONLY || f.includes(process.env.ONLY);

/* Несколько вкладок сразу: вся проверка укладывается примерно в минуту */
const pool = async (jobs, size = Math.max(4, Math.min(14, cpus().length - 2))) => { const q = [...jobs]; await Promise.all(Array.from({ length: size }, async () => { while (q.length) await q.shift()(); })); };
let fails = 0, done = 0; const looks = [];
const report = (where, list) => { if (list.length) { fails += list.length; console.log(where); list.forEach(x => console.log('   ' + x)); } };
for (const v of views.filter(fits)) {
  for (const t of ['light', 'dark']) {
    for (const [w, h] of [[1280, 800], [1000, 720], [560, 760]]) {
      looks.push(async () => {
        const p = await open(`${v}&theme=${t}`, w, h);
        report(`${v} ${t} ${w}`, [...await p.run(LAYOUT), ...p.problems()]); done++;
        if (shots) await p.shot(`${v.replace(/\W+/g, '-')}-${t}-${w}`);
        await p.close();
      });
    }
  }
}
for (const hash of ['s=list&t=light', 's=meeting&t=dark&d=b', 's=tray&t=dark&w=slim', 's=settings&t=light&c=err', 's=setup&t=dark']) {
  for (const w of [1440, 700]) {
    looks.push(async () => {
      const p = await open('index.html#' + hash, w, 900);
      report(`index ${hash} ${w}`, [...await p.run(LAYOUT), ...p.problems()]); done++;
      await p.close();
    });
  }
}
await pool(looks);
console.log(`Вид: проверено ${done}, замечаний ${fails}`);

/* Нажатия: каждая проверка возвращает true */
const HELP = `const z = ms => new Promise(r => setTimeout(r, ms)), till = async f => { for (let i = 0; i < 100 && !f(); i++) await z(100); return !!f(); }, q = s => document.querySelector(s), act = (a, more = '') => { const e = q('[data-act="' + a + '"]' + more); if (!e) throw new Error('нет кнопки ' + a); e.click(); return e; };`;
const common = [
  ['реплика включает звук с этого места', `q('[data-line="3"] p').click(); return S.play.on && Math.abs(S.play.t - cur().lines[3][0]) < 1 && q('[data-line="3"]').classList.contains('now')`],
  ['тема правится на месте', `act('topic'); const t = q('#topic'); t.value = 'Новая тема <b>'; t.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); return cur().topic === 'Новая тема <b>' && q('.topic-edit').textContent.includes('Новая тема <b>')`],
  ['Esc отменяет правку темы', `const was = cur().topic; act('topic'); q('#topic').value = 'мусор'; q('#topic').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); await z(50); return cur().topic === was && !q('#topic')`],
  ['имя меняется во всей встрече и в итогах', `act('who', '[data-sp="s3"]'); act('who-set', '[data-arg="Лев Гречишников"]'); return !q('#app').textContent.includes('Собеседник 3') && cur().summary.tasks[3].startsWith('Лев Гречишников')`],
  ['другая встреча из календаря в один клик и обратно', `const was = cur().topic; act('swap'); const mid = cur().topic; q('.toast .btn').click(); return mid.startsWith('Разбор отзывов') && cur().topic === was`],
  ['повтор итогов другой моделью', `Acts.retry({ dataset: {} }); q('#retry-model').value = 'Claude Opus'; act('retry-go'); const mid = cur().status; return mid === 'work' && await till(() => cur().status === 'ok')`],
  ['итоги правятся, заголовки закреплены', `act('sum-edit'); q('[data-sum="open"]').value = 'Один вопрос'; act('sum-save'); return cur().summary.open.length === 1 && q('.summary').textContent.includes('Открытые вопросы')`],
];
const list = [
  ['поиск находит слова из разговора и ведёт к ним', `const i = q('#q'); i.focus(); i.value = 'фотографи'; i.dispatchEvent(new Event('input', { bubbles: true })); const ok = document.activeElement.id === 'q' && !!q('.hit mark'); q('.hit').click(); await z(100); const e = q('.flash'); return ok && S.id === 'm03' && !!e && e.getBoundingClientRect().height > 0`],
  ['поиск по участнику', `S.q = 'кедрин'; draw(); return find().length === 5`],
  ['удаление нескольких и возврат', `['m08', 'm09'].forEach(i => pick(i)); act('del', '[data-arg="sel"]'); const n = S.meetings.length; q('.toast .btn').click(); return n === 18 && S.meetings.length === 20`],
];
const tests = [];
for (const d of 'abc') {
  common.forEach(t => tests.push([`${d}.html?view=meeting`, ...t]));
  list.forEach(t => tests.push([`${d}.html?`, ...t]));
  tests.push([`${d}.html?view=meeting&case=err`, 'ошибка исправляется кнопкой', `act('fix'); return await till(() => cur().status === 'ok' && q('.summary'))`]);
}
tests.push(
  ['a.html?', 'фильтр по программе', `const s = q('[data-set="app"]'); s.value = 'dove'; s.dispatchEvent(new Event('change', { bubbles: true })); return document.querySelectorAll('.item').length === 3`],
  ['a.html?', 'стрелка переходит к соседней встрече', `q('[data-k="i-m03"]').focus(); document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })); return S.id === 'm04'`],
  ['b.html?', 'лента разворачивает итоги', `act('expand', '[data-id="m03"]'); return !!q('.entry .summary')`],
  ['c.html?', 'неделя: просмотр и переход', `q('.ev[data-id="m06"]').click(); const f = !!q('.flyout'); q('.flyout [data-act="open"]').click(); return f && S.page === 'meeting' && S.id === 'm06'`],
  ['c.html?', 'неделя листается', `act('shift', '[data-arg="-7"]'); return document.querySelectorAll('.ev').length === 4`],
  ...['a', 'b', 'v'].map(v => [`summary.html?v=${v}&case=edit`, 'итоги: уровень, модель и сервис меняются, лишний уровень сбрасывается', `const set = (e, x) => { if (x !== undefined) e.value = x; else e.checked = true; e.dispatchEvent(new Event('change', { bubbles: true })); }, lit = () => document.querySelectorAll('.steps')[0].querySelectorAll('.on').length; set(q('[name="main-l"][value="ultra"]')); const six = lit(); set(q('[data-c="main.m"]'), '4'); const low = lit(); act('check', '[data-arg="main"]'); const ok = await till(() => q('.ok-t')); set(q('[data-c="main.who"]'), ''); return six === 6 && low === 1 && ok && !q('[name="main-l"]')`]),
  ['tray.html?case=rec', '«Стоп» переводит в обработку', `act('stop'); return now === 'work'`],
  ['tray.html?case=ending', 'отсчёт идёт, время записи стоит, в конце запись закрывается', `const big = q('.big').textContent, n = S.end; await till(() => S.end <= n - 2); const same = q('.big').textContent === big && q('.js-end').textContent === S.end + ' с'; S.end = 1; return same && await till(() => now === 'work') && S.end === null`],
  ['a.html?view=meeting&case=ending', 'отсчёт в строке и во встрече, в конце идёт обработка', `const two = document.querySelectorAll('.js-end').length >= 2; S.end = 1; return two && await till(() => cur().status === 'work')`],
  ['tray.html?case=rec', '«Не сохранять» спрашивает и удаляет', `act('drop'); const ask = q('.panel').textContent.includes('Удалить запись'); act('drop-go'); return ask && now === 'idle'`],
  ['widget.html?case=rec', 'имя берётся из другой встречи календаря, «Вернуть» возвращает', `const was = q('.name').title; act('open'); act('pick', '[data-arg="e2"]'); const mid = q('.name').title; q('.toast .btn').click(); return mid.startsWith('Планёрка') && !q('.w-edit') && q('.name').title === was`],
  ['widget.html?case=untitled', 'своё имя сохраняется по Enter', `act('open'); const f = document.activeElement.id === 'own'; q('#own').value = '  Звонок <b>  Ренате '; q('#own').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); return f && q('.name').title === 'Звонок <b> Ренате' && !q('.name.ask')`],
  ['widget.html?case=edit', 'Esc отменяет правку имени', `const was = q('.name').title; q('#own').value = 'мусор'; q('#own').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); return q('.name').title === was && !q('.w-edit')`],
  ['widget.html?case=edit', 'стрелка ведёт из поля к списку', `q('#own').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })); return document.activeElement.dataset.arg === 'e1'`],
  ['widget.html?case=edit', 'отсчёт секунд не сбрасывает набранное имя', `q('#own').value = 'Пишу'; const t = q('.js-rec').textContent; await till(() => q('.js-rec').textContent !== t); return q('#own').value === 'Пишу'`],
  ['widget.html?case=start', 'отсчёт переходит в запись', `return !!q('.tb-count') && await till(() => q('.t .js-rec')) && q('.name').title.startsWith('Согласование')`],
  ['widget.html?case=start', 'начало записи отменяется', `act('skip'); return !q('.t.on') && q('.toast').textContent.includes('не записывается')`],
  ['widget.html?case=rec', 'пауза открывает «Возобновить» и «Стоп», стоп сворачивает в кружок', `const a = !q('.t [data-act="stop"]'); act('pause-w'); const b = q('.t').textContent.includes('Пауза') && !!q('.t [data-act="stop"]'); act('pause-w'); const c = !q('.t [data-act="stop"]'); act('pause-w'); act('stop'); q('.t').getAnimations().forEach(x => x.finish()); return a && b && c && !q('.t.on') && q('.t').offsetWidth <= 40`],
  ['widget.html?case=ending', 'запись закрылась посреди правки, имя не теряется', `act('open'); q('#own').value = 'Моё имя'; S.end = 1; const kept = await till(() => q('#app').textContent.includes('Запись закрыта')) && q('#own').value === 'Моё имя'; act('save'); return kept && recs[0].own === 'Моё имя' && !q('.w')`],
  ['widget.html?case=two', 'у каждого созвона своё имя', `act('open', '[data-id="b"]'); act('pick', '[data-arg="e4"]'); const n = [...document.querySelectorAll('.name')].map(e => e.title); return n[0].startsWith('Согласование') && n[1] === 'Набор сезонных смен'`],
  ['voices.html?v=now', 'два голоса с одним именем складываются в строку и делятся обратно', `const n = () => document.querySelectorAll('.track').length, was = n(); act('way', '[data-arg="a"]'); const one = n(); act('card', '[data-arg="2"]'); act('apart', '[data-arg="5"]'); return was === 6 && one === 5 && n() === 6 && q('.lane-names').textContent.includes('Собеседник 5')`],
  ['voices.html?v=b', 'строка раскрывает голоса, новое имя получают оба', `act('twist'); const n = document.querySelectorAll('.track').length; act('card', '[data-arg="5"]'); q('#name').value = 'Тимур Новый'; act('apply'); return n === 7 && !q('#app').textContent.includes('Бережной') && document.querySelectorAll('.lane-names .who').length === 4`],
  ['live.html?', 'слова дописываются в ленте и над виджетом, показанное не меняется', `const f = () => q('.feed').textContent, a = f(); return !!q('.cap-line') && await till(() => f().length > a.length + 20) && f().startsWith(a)`],
  ['live.html?', 'пауза останавливает текст и убирает фразы, «Продолжить» идёт с того же места', `act('pause'); const a = q('.feed').textContent; await z(700); const same = q('.feed').textContent === a && !q('.cap-line'); act('pause'); return same && await till(() => q('.feed').textContent.length > a.length) && q('.feed').textContent.startsWith(a)`],
  ['live.html?', 'фразы выключаются отдельно от ленты', `act('pops'); await z(200); const a = !q('.cap-line') && !!q('.utter'); act('pops'); return a && await till(() => q('.cap-line'))`],
  ['live.html?case=off', 'живой текст включается из панели', `const a = !q('.feed') && !q('.cap-line') && !!q('.recent'); act('live'); return a && await till(() => q('.utter') && q('.cap-line'))`],
  ['live.html?', 'лента не прыгает, когда читаешь выше, кнопка возвращает к последней фразе', `await till(() => q('.feed').scrollHeight > q('.feed').clientHeight + 40); const f = q('.feed'); f.scrollTop = 0; await z(300); const up = f.scrollTop === 0 && !q('.down').hidden; act('last'); await z(150); return up && f.scrollHeight - f.scrollTop - f.clientHeight < 24 && q('.down').hidden`],
  ['live.html?', 'над виджетом по умолчанию только собеседники, «Все» добавляет меня', `const a = !q('.cap-line.me'); B.whose = 'all'; draw(); return a && await till(() => q('.cap-line.me'))`],
  ['live.html?panel=0', 'печать идёт по буквам и догоняет речь', `from = Date.now() - 23000; let part = 0; for (let i = 0; i < 200; i++) { const e = q('.cap-line:last-child s'); if (e && e.textContent) part++; await z(20); } const lag = said(clockT()).filter(s => typed.has(s.i)).every(s => s.text.length - typed.get(s.i) < 14); return part > 5 && lag`],
  ['live.html?set=1&show=word', 'настройки облачков действуют сразу и сбрасываются', `const set = (k, v) => { const e = q('[data-b="' + k + '"]'); e.value = v; e.dispatchEvent(new Event('input', { bubbles: true })); e.dispatchEvent(new Event('change', { bubbles: true })); }; const a = !q('[data-b="speed"]') && !q('.cap-line u'); set('count', '1'); set('keep', '999'); set('plate', '0'); set('size', '22'); await z(200); const b = document.querySelectorAll('.cap-line').length === 1 && q('.caps-live').classList.contains('thin') && getComputedStyle(q('.cap-line')).fontSize === '22px'; act('reset'); return a && b && B.show === 'type' && !!q('[data-b="speed"]') && q('[data-act="reset"]').disabled`],
  ['live.html?case=hush&set=1', 'в тишине облачка гаснут, а «Пока не вытеснит новое» их оставляет', `const a = !q('.cap-line'); B.keep = 999; draw(); await z(150); return a && document.querySelectorAll('.cap-line').length === 3`],
  ['live.html?set=1&show=full', 'целое предложение появляется только законченным', `const seen = []; for (let i = 0; i < 60; i++) { document.querySelectorAll('.cap-line').forEach(e => seen.push(e.textContent)); await z(100); } return seen.length > 0 && seen.every(x => TALK.some(l => l[2] === x))`],
  ['settings.html?s=text', 'модель скачивается и выбирается', `act('m-load', '[data-arg="para3"]'); C.models.para3 = 99.9; await till(() => q('[data-act="m-pick"][data-arg="para3"]')); act('m-pick', '[data-arg="para3"]'); return C.model === 'para3'`],
  ['settings.html?s=text&case=err', 'ошибка модели исправляется, запасной вариант проверяется', `act('fix-model'); await till(() => q('.infobar.ok')); act('check', '[data-arg="back"]'); return await till(() => document.querySelectorAll('.infobar.ok').length === 2)`],
  ['settings.html?s=cal&case=err', 'календарь проверяется', `act('check', '[data-arg="cal"]'); return await till(() => q('.infobar.ok'))`],
  ['a.html?case=update', 'кнопка обновляет и пропадает', `act('upd'); const busy = q('.upd').textContent.includes('Обновляю'); return busy && await till(() => !q('.upd') && q('.toast')) && q('.toast').textContent.includes('0.2.0')`],
  ['settings.html?s=upd&case=upd-fail', 'после неудачи обновление повторяется', `act('upd'); return await till(() => q('.inner').textContent.includes('Reco 0.2.0'))`],
  ['settings.html?s=upd', 'проверка обновлений отвечает', `act('upd-ask'); return await till(() => q('.inner').textContent.includes('только что'))`],
  ['settings.html?s=voices', 'человек открывается, реплика играет, поиск сужает, имя меняется и возвращается', `act('v-open', '[data-arg="Марина Осокина"]'); const n = document.querySelectorAll('.line').length; act('v-say'); const on = document.querySelectorAll('.line.on').length === 1; act('v-say'); const off = !q('.line.on'); const i = q('#vq'); i.focus(); i.value = 'смен'; i.dispatchEvent(new Event('input', { bubbles: true })); const m = document.querySelectorAll('.line').length; act('v-name'); const r = q('#ren'); r.value = 'Марина Лесная'; r.dispatchEvent(new Event('input', { bubbles: true })); act('ren-go'); const now = q('h1').textContent; q('.toast .btn').click(); return n > m && m > 0 && on && off && now === 'Марина Лесная' && q('h1').textContent === 'Марина Осокина'`],
  ['settings.html?s=voices', 'имя, которое уже есть, объединяет двоих', `const n = document.querySelectorAll('.sc.go').length; act('v-name', '[data-arg="Марина Осокина"]'); const i = q('#ren'); i.value = 'бер'; i.dispatchEvent(new Event('input', { bubbles: true })); act('ren-pick'); const t = q('#ren-go').textContent; act('ren-go'); return t === 'Объединить' && document.querySelectorAll('.sc.go').length === n - 1`],
  ['settings.html?s=hooks', 'хук проверяется на готовой встрече', `act('hook-test'); act('hook-run'); return q('#hook-out').textContent.includes('Код завершения 0')`],
  ['setup.html?', 'первая настройка проходится за 4 шага', `for (let i = 0; i < 4; i++) act('next'); return q('h1').textContent === 'Reco готов'`],
);
for (const d of 'abc') tests.push(
  [`${d}.html?view=meeting&case=glued`, 'меню делит запись на две встречи, «Вернуть» собирает обратно', `const n = S.meetings.length; act('more'); act('cut'); const t = q('#cut-topic').value, at = S.cut.i; act('cut-go'); const two = S.meetings.length === n + 1 && cur().lines.length === 5 && byId('m21b').lines.length === 4 && byId('m21b').start === '16:01' && Object.keys(byId('m21b').speakers).join() === 's3,s4'; q('.toast .btn').click(); return t === 'Набор сезонных смен' && at === 5 && two && S.meetings.length === n && cur().lines.length === 9`],
  [`${d}.html?view=meeting&case=torn`, 'объединение с предыдущей и возврат', `const n = S.meetings.length; act('more'); act('merge'); act('merge-go'); const one = S.meetings.length === n - 1 && cur().id === 'm21' && cur().min === 31 && cur().lines.length === 5 && Object.keys(cur().speakers).length === 2; q('.toast .btn').click(); return one && S.meetings.length === n && S.id === 'm22'`],
);
tests.push(
  ['a.html?view=meeting&case=glued', 'место деления двигается по репликам, тема не теряется', `act('more'); act('cut'); q('#cut-topic').value = 'Моя тема'; act('cut-move', '[data-arg="-1"]'); act('cut-move', '[data-arg="-1"]'); act('cut-move', '[data-arg="1"]'); return S.cut.i === 4 && q('#cut-topic').value === 'Моя тема' && q('.dialog').textContent.includes('до праздников')`],
  ['a.html?view=meeting&case=glued', 'итоги пишутся заново для обеих', `act('more'); act('cut'); act('cut-go'); return await till(() => cur().status === 'ok' && byId('m21b').status === 'ok') && byId('m21b').summary.tasks[0].startsWith('Тимур') && cur().summary.tasks.length === 1`],
  ['a.html?view=meeting&case=glued', 'правая кнопка на реплике делит с неё', `S.tab = 'text'; draw(); const l = q('[data-line="3"]'); l.scrollIntoView(); const r = l.getBoundingClientRect(); l.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 80, clientY: r.top + 10 })); act('cut'); return S.cut.i === 3`],
  ['a.html?view=meeting', 'без соседней встречи объединять не с чем', `act('more'); return !!q('.flyout [data-act="cut"]') && !q('.flyout [data-act="merge"]')`],
);
/* Дорожки по людям: настоящая мышь и клавиши */
tests.push(
  ['a.html?view=meeting&case=voices', '«Да» подписывает голос и в прошлых встречах, «Вернуть» отменяет везде', `const free = () => S.meetings.flatMap(m => Object.values(m.speakers)).filter(s => s.vid === 'v7' && !s.name).length, a = free(); q('.infobar [data-act="who-set"]').click(); const b = free(), t = q('.toast').textContent; q('.toast .btn').click(); return a === 3 && b === 0 && t.includes('Лев Гречишников, и ещё в 2 прошлых встречах') && free() === 3 && !!q('.infobar [data-act="voice-no"]')`],
  ['a.html?view=meeting&case=voices', '«Нет» убирает вопрос, имя не ставится', `act('voice-no'); return !q('.infobar [data-act="voice-no"]') && !cur().speakers.s3.name`],
  ['a.html?view=meeting&case=voices', 'узнанное имя подтверждается', `act('who', '.sp-s1'); act('voice-yes'); return cur().speakers.s1.auto === false && !q('.heard')`],
  ['a.html?view=meeting', 'из карточки имени открываются все реплики человека', `act('who', '.sp-s1'); act('person'); return S.person === 'Марина Осокина' && find().length === 6 && find().every(r => r.hits.every(h => spk(r.m, h.who) === S.person))`],
  ['a.html?', 'поиск по имени предлагает реплики человека, слова ищутся только у него', `S.q = 'осок'; draw(); q('.person').click(); const i = q('#q'); i.value = 'склад'; i.dispatchEvent(new Event('input', { bubbles: true })); const own = find().every(r => r.hits.every(h => spk(r.m, h.who) === 'Марина Осокина')); act('person', ':not([data-arg])'); return own && S.person === null`],
  ['settings.html?s=voices', 'голос забывается и возвращается', `const n = () => document.querySelectorAll('.sc.go').length, a = n(); act('v-open'); const who = q('h1').textContent; act('v-forget'); const b = n(); q('.toast .btn').click(); const back = q('h1').textContent === who; act('v-back'); return b === a - 1 && back && n() === a`],
);
const seen1 = i => `(() => { const e = document.querySelector('[data-line="${i}"]'), r = e?.getBoundingClientRect(), b = e?.closest('[data-scroll]').getBoundingClientRect(), t = S.play.t; return !!e && e.classList.contains('now') && r.height > 0 && r.bottom > b.top && r.top < b.bottom && t >= cur().lines[${i}][0] && t < (cur().lines[${i} + 1]?.[0] ?? 1e9); })()`;
const names = `[...document.querySelectorAll('.lane-names > div')].map(e => (e.querySelector('.who, .sp-me, .lane-more, .c2') || e).textContent.replace(/[\uE000-\uF8FF]/g, '').trim())`;
const lanes = [
  ['', 'отрезок ведёт к месту в звуке и в расшифровке', async p => { for (const [i, at] of [[20, .5], [2, .02], [38, .98]]) { await p.tap(`[data-seg="${i}"]`, at); if (!await p.run(seen1(i))) return `реплика ${i} не показана`; } return true; }],
  ['', 'стрелки двигают позицию', async p => { await p.tap('[data-seg="20"]'); const a = await p.run('S.play.t'); await p.key('ArrowRight'); await p.key('ArrowRight'); await p.key('ArrowLeft'); return Math.abs(await p.run('S.play.t') - a - 10) < 1; }],
  ['', 'имя правится в дорожке', async p => { await p.tap('.lane-names [data-sp="s3"]'); await p.tap('.flyout [data-arg="Лев Гречишников"]'); return await p.run(`${names}.includes('Лев Гречишников') && cur().summary.tasks[3].startsWith('Лев')`); }],
  ['', 'образец голоса играет, сам кончается, место в записи не сбивается', async p => { await p.run('playFrom(700, false)'); await p.tap('.lane-names .say[data-arg="s3"]'); const a = await p.run(`S.play.on && S.say?.k === 's3' && spk(cur(), cur().lines[lineAt(cur(), S.play.t)][1]) === 'Собеседник 3' && !!document.querySelector('.say.on')`), first = await p.run('S.play.t'); await p.run('S.play.t = S.say.to'); for (let i = 0; i < 30 && await p.run('!!S.say'); i++) await sleep(100); const b = await p.run('S.play.t === 700 && !S.play.on'); await p.tap('.lane-names .say[data-arg="s3"]'); const c = Math.abs(await p.run('S.play.t') - first) > 9; await p.tap('.lane-names .say[data-arg="s3"]'); return a && b && c && await p.run('!S.say && S.play.t === 700') || JSON.stringify([a, b, c]); }],
  ['', 'голос слушается из карточки имени, карточка не закрывается', async p => { await p.tap('.lane-names [data-sp="s3"]'); await p.tap('.flyout .js-say'); const a = await p.run(`S.say?.k === 's3' && document.querySelector('.js-quote').textContent.includes('фраза 1 из 5')`); await p.tap('.flyout [data-arg="Лев Гречишников"]'); return a && await p.run(`cur().speakers.s3.name === 'Лев Гречишников'`); }],
  ['', 'доли речи сходятся, высота в пределах 100', async p => p.run(`(() => { const n = [...document.querySelectorAll('.lane-names .pc')].reduce((a, e) => a + parseInt(e.textContent), 0); return Math.abs(n - 100) <= 2 && document.querySelectorAll('.track').length === 4 && document.querySelector('.player').offsetHeight <= 100; })()`)],
  ['crowd', 'много людей: самые говорящие, остальные по нажатию', async p => { const n = () => p.run(`[${names}, document.querySelectorAll('.track').length, document.querySelector('.player').offsetHeight]`), a = await n(); await p.tap('.track [data-seg="16"]'); const at = await p.run(seen1(16)); await p.tap('.lane-more'); const b = await n(); await p.tap('.track [data-seg="13"]'); const one = await p.run(seen1(13)); await p.tap('.lane-more'); const d = await n(); return a[1] === 4 && a[2] <= 100 && a[0][3] === 'Ещё 6 человек' && at && b[1] === 10 && b[0].includes('Рената Зимородова') && one && d[1] === 4 || JSON.stringify([a, at, b, one, d]); }],
  ['crowd', 'безымянный из свёрнутых дорожек не теряется', async p => { await p.run(`cur().speakers.s5.name = null; S.tab = 'text'; draw()`); await p.tap('.name-hint .btn'); return p.run(`!!document.querySelector('.flyout #who-name')`); }],
  ['nosplit', 'голоса не разделены: две дорожки, разделить', async p => { const a = await p.run(names); await p.tap('.lane-names [data-sp="them"]'); await p.tap('.flyout [data-act="split"]'); for (let i = 0; i < 100 && await p.run(`cur().status !== 'ok'`); i++) await sleep(100); const b = await p.run(names); return a.join() === 'Я,Собеседники' && b.join() === 'Я,Дарья Полынина,Собеседник 2' || JSON.stringify([a, b]); }],
  ['noaudio', 'без звука отрезки ведут по расшифровке', async p => { await p.tap('[data-seg="1"]'); return p.run(`${seen1(1)} && !S.play.on && !document.querySelector('.js-play, .toast')`); }],
  ['work', 'идёт обработка: две записанные дорожки, звук слушается', async p => { const a = await p.run(names); await p.tap('.lanes .wave', .5); return a.join() === 'Микрофон,Звонок' && await p.run(`Math.abs(S.play.t - cur().min * 30) < 60 && !document.querySelector('[data-seg]')`); }],
  ['rec', 'идёт запись: дорожки живые, «Стоп» ведёт в обработку', async p => { const px = () => p.run(`document.querySelector('[data-live] canvas').toDataURL()`), a = await px(); await sleep(1100); const b = await px(); await p.tap('[data-act="rec-stop"]'); return a.length > 1000 && a !== b && await p.run(`cur().status === 'work' && !!document.querySelector('[data-wave]')`); }],
  ['silent', 'собеседники не записались: дорожка пустая', async p => p.run(`${names}.join() === 'Я,Собеседники' && document.querySelector('.lanes').textContent.includes('звук не записан')`)],
];
lanes.forEach(([c, ...t]) => tests.push([`a.html?view=meeting&case=${c}`, ...t]));
tests.push(['c.html?view=meeting', 'дорожка в В ведёт к месту в звуке', async p => { await p.tap('[data-seg="20"]', .3); return p.run(`S.tab === 'sum' && S.play.t >= cur().lines[20][0] && S.play.t < cur().lines[21][0]`); }]);

let ok = 0;
const VARIANTS = ['light', 'dark'].flatMap(t => [[1280, 800], [1000, 720], [560, 760]].map(([w, h]) => [t, w, h]));
await pool(VARIANTS.flatMap(([t, w, h]) => tests.filter(x => fits(x[0])).map(([file, name, body]) => async () => {
  const p = await open(`${file}&theme=${t}`, w, h, typeof body === 'function'); let r;
  try { r = typeof body === 'function' ? await body(p) : await p.run(`(async () => { ${HELP} ${body} })()`); } catch (e) { r = e.message.split('\n')[0]; }
  const errs = p.problems(); if (r === true && !errs.length) ok++; else { fails++; console.log(`НЕТ  ${file} ${t} ${w} ${name}: ${r} ${errs}`); }
  await p.close();
})));
console.log(`Нажатия: ${ok} из ${tests.filter(x => fits(x[0])).length * VARIANTS.length}`);
ws.close(); edge.kill(); await sleep(400);
try { rmSync(prof, { recursive: true, force: true }); } catch { /* профиль ещё занят, его уберёт система */ }
process.exit(fails ? 1 : 0);
