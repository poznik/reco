/* Общее поведение макетов: тема, поиск, проигрыватель, правка, повтор этапа, всплывающие окна.
   Каждая страница задаёт View.render(), всё остальное берёт отсюда. */

const P = new URLSearchParams(location.search);
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];

const setTheme = t => { document.documentElement.dataset.theme = t; window.drawWaves?.(); };
setTheme(P.get('theme') || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'));
addEventListener('message', e => { if (e.data && e.data.theme) setTheme(e.data.theme); });
const page = (file, extra = {}) => file + '?' + new URLSearchParams({ theme: document.documentElement.dataset.theme, ...extra });

/* ---------- Значки ---------- */
const GLYPH = {
  search: 'E721', settings: 'E713', more: 'E712', trash: 'E74D', copy: 'E8C8', edit: 'E70F', x: 'E711', check: 'E73E',
  down: 'E70D', up: 'E70E', right: 'E76C', left: 'E76B', back: 'E72B', play: 'F5B0', pause: 'E769', stop: 'EE95',
  mic: 'E720', volume: 'E767', refresh: 'E72C', calendar: 'E787', people: 'E716', person: 'E77B', folder: 'E8B7',
  openfolder: 'E838', download: 'E896', filter: 'E71C', warn: 'E7BA', error: 'E783', info: 'E946', ok: 'E930', history: 'E81C',
  export: 'EDE1', add: 'E710', video: 'E714', headphones: 'E7F6', key: 'E8D7', pc: 'E977', code: 'E943', disk: 'EDA2',
  back10: 'ED3C', fwd: 'ED3D', swap: 'E8AB', menu: 'E700', today: 'E8D1', week: 'E8C0', list: 'E8FD', message: 'E8BD',
  text: 'E8D2', send: 'E724', screen: 'E7F4', wifi: 'F384', undo: 'E7A7', page: 'E7C3', quiet: 'E708', all: 'E71D',
  min: 'E921', max: 'E922', close: 'E8BB', pane: 'E8A0', bulb: 'EA80', link: 'E71B', multi: 'E762', call: 'E717', cut: 'E8C6', merge: 'EA3C', nosound: 'E74F',
};
const g = n => String.fromCharCode(parseInt(GLYPH[n], 16));
const ic = (n, cls = '') => `<i class="ic ${cls}" aria-hidden="true">${g(n)}</i>`;
const appIco = (a, cls = '') => `<span class="app-ico ${cls}" style="background:${APPS[a].color}" title="${APPS[a].name}">${ic(APPS[a].glyph)}</span>`;
const RING = '<svg class="ring" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="10"/></svg>';

/* Знак Reco, «Диск» из logo.html. state: idle, rec, work, help. Мелко волной идут сами полоски, крупно волна — просвет в круге */
function recoDisc(s, at) {
  const small = s < 40, n = s < 14 ? 3 : small ? 5 : 7, wave = i => Math.sin((i + .5) / n * Math.PI * 2), top = [], low = [];
  const bar = (x, y, w, h) => `<rect x="${+(at + x).toFixed(3)}" y="${+(at + y).toFixed(3)}" width="${+w.toFixed(3)}" height="${+h.toFixed(3)}" rx="${+(Math.min(w, h) / 2).toFixed(3)}"/>`;
  const g = small ? Math.max(1, Math.round(s * .07)) : s * .045, w = small ? Math.floor((s - g * (n - 1)) / n) : (s - g * (n - 1)) / n, from = small ? Math.floor((s - w * n - g * (n - 1)) / 2) : 0;
  for (let i = 0; i < n; i++) {
    const x = from + i * (w + g);
    if (small) { const h = Math.round((n === 3 ? [.5, 1, .67] : [.5, .8, .56, .8, .5])[i] * s); top.push(bar(x, Math.round((s - h) / 2 - (n === 3 ? 0 : wave(i) * s * .1)), w, h)); continue; }
    const r = s / 2, half = Math.sqrt(Math.max(0, r * r - ((x + w / 2 - r) * .93) ** 2)), cut = s * .055, edge = r - wave(i) * s * .22 - cut / 2;
    top.push(bar(x, r - half, w, edge - r + half)); low.push(bar(x, edge + cut, w, r + half - edge - cut));
  }
  return { top, low };
}
let recoIds = 0;
function recoIcon(state = 'idle', size = 16, ink = 'currentColor') {
  let side = Math.round(size * { idle: .88, help: .88, rec: .56, work: .5 }[state]);
  if (state === 'idle' || state === 'help') side = size - 2 * Math.round(size * .06); else side -= (size - side) % 2;
  const m = recoDisc(side, (size - side) / 2), id = 'reco' + recoIds++, u = size / 16, grid = s => `<g transform="scale(${u})">${s}</g>`;
  const mark = (c, dim) => `<g fill="${c}">${m.top.join('')}<g opacity="${dim}">${m.low.join('')}</g></g>`, tri = 'M11 5.4 15.3 14.2H6.7Z';
  const body = {
    idle: () => mark(ink, .5),
    rec: () => `<circle cx="${size / 2}" cy="${size / 2}" r="${size / 2}" fill="#e0372b"/>${mark('#fff', .75)}`,
    work: () => grid(`<circle cx="8" cy="8" r="6.8" fill="none" stroke="${ink}" stroke-opacity=".3" stroke-width="1.6"/><path d="M8 1.2A6.8 6.8 0 0 1 14.8 8" fill="none" stroke="#2f9bea" stroke-width="2" stroke-linecap="round"><animateTransform attributeName="transform" type="rotate" from="0 8 8" to="360 8 8" dur="1.6s" repeatCount="indefinite"/></path>`) + mark(ink, .5),
    help: () => `<mask id="${id}" maskUnits="userSpaceOnUse" x="0" y="0" width="${size}" height="${size}"><rect width="${size}" height="${size}" fill="#fff"/>${grid(`<path d="${tri}" stroke="#000" stroke-width="3.4" stroke-linejoin="round"/>`)}</mask><g mask="url(#${id})" fill="${ink}">${m.top.slice(0, 3).join('')}</g>${grid(`<path d="${tri}" fill="#f7b500" stroke="#f7b500" stroke-width="1.4" stroke-linejoin="round"/><path d="M11 8.4V10.9M11 12.7V12.8" stroke="#241a00" stroke-width="1.4" stroke-linecap="round"/>`)}`,
  }[state]();
  return `<svg width="${size}" height="${size}" viewBox="0 0 ${size} ${size}" fill="none" aria-hidden="true">${body}</svg>`;
}

/* ---------- Текст, время ---------- */
const esc = s => String(s ?? '').replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const norm = s => String(s ?? '').toLowerCase().replace(/ё/g, 'е');
const plural = (n, a, b, c) => { const d = n % 10, h = n % 100; return n + ' ' + (d === 1 && h !== 11 ? a : d >= 2 && d <= 4 && (h < 12 || h > 14) ? b : c); };
const clock = s => { s = Math.max(0, Math.floor(s)); const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, x = String(s % 60).padStart(2, '0'); return h ? `${h}:${String(m).padStart(2, '0')}:${x}` : `${m}:${x}`; };
const dur = min => min < 60 ? `${min} мин` : `${Math.floor(min / 60)} ч${min % 60 ? ' ' + (min % 60) + ' мин' : ''}`;
const toMin = t => { const [h, m] = t.split(':').map(Number); return h * 60 + m; };
const fromMin = n => `${String(Math.floor(n / 60)).padStart(2, '0')}:${String(n % 60).padStart(2, '0')}`;
const D = iso => new Date(iso + 'T12:00:00');
const isoOf = d => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
const addDays = (iso, n) => { const d = D(iso); d.setDate(d.getDate() + n); return isoOf(d); };
const MON = ['января', 'февраля', 'марта', 'апреля', 'мая', 'июня', 'июля', 'августа', 'сентября', 'октября', 'ноября', 'декабря'];
const WD = ['воскресенье', 'понедельник', 'вторник', 'среда', 'четверг', 'пятница', 'суббота'];
const dayMonth = iso => `${D(iso).getDate()} ${MON[D(iso).getMonth()]}`;
const weekday = iso => WD[D(iso).getDay()];
const cap = s => s[0].toUpperCase() + s.slice(1);
const dayName = iso => iso === TODAY ? 'Сегодня' : iso === addDays(TODAY, -1) ? 'Вчера' : cap(weekday(iso));
const dayTitle = iso => iso === TODAY || iso === addDays(TODAY, -1) ? `${dayName(iso)}, ${weekday(iso)} ${dayMonth(iso)}` : `${cap(weekday(iso))}, ${dayMonth(iso)}`;
const span = m => m.status === 'rec' ? `с ${m.start}` : `${m.start}–${fromMin(toMin(m.start) + m.min)}`;
const surname = n => n.split(' ')[1] || n;
const peopleShort = (m, max = 3) => {
  if (!m.people.length) return 'Участники неизвестны';
  const s = m.people.map(surname);
  return s.length <= max ? s.join(', ') : `${s.slice(0, max - 1).join(', ')} и ещё ${s.length - max + 1}`;
};
const topicOf = m => m.topic || 'Без темы';

function hl(text, q) {
  if (!q) return esc(text);
  const n = norm(text), k = norm(q.trim());
  if (!k) return esc(text);
  let out = '', i = 0, j;
  while ((j = n.indexOf(k, i)) >= 0) { out += esc(text.slice(i, j)) + '<mark>' + esc(text.slice(j, j + k.length)) + '</mark>'; i = j + k.length; }
  return out + esc(text.slice(i));
}
/* Отрывок вокруг найденного слова */
function snippet(text, q, around = 46) {
  const at = norm(text).indexOf(norm(q.trim()));
  if (at < 0) return esc(text);
  let a = Math.max(0, at - around), b = Math.min(text.length, at + q.length + around);
  if (a > 0) a = text.indexOf(' ', a) + 1;
  if (b < text.length) b = text.lastIndexOf(' ', b);
  return (a > 0 ? '…' : '') + hl(text.slice(a, b), q) + (b < text.length ? '…' : '');
}

/* ---------- Состояние ---------- */
const S = {
  meetings: MEETINGS.map(m => structuredClone(m)),
  q: P.get('q') || '', app: 'all', st: 'all', sel: new Set(), anchor: null,
  id: 'm03', page: P.get('view') === 'meeting' ? 'meeting' : 'list', tab: 'sum', hideList: false, lanesOpen: false,
  edit: null, editSum: false, play: { t: 0, on: false, rate: 1 }, recFrom: Date.now() - (12 * 60 + 47) * 1000,
  person: null, /* показываем реплики только этого человека */
  say: null, said: {}, /* играет образец голоса: чей, до какой секунды, куда вернуться */
  end: null, /* секунд до закрытия записи: созвон кончился, идёт отсчёт */
};
const byId = id => S.meetings.find(m => m.id === id);
const cur = () => byId(S.id);
const spk = (m, k) => k === 'me' ? 'Я' : (m.speakers[k]?.name || `Собеседник ${m.speakers[k]?.n || k.slice(1)}`);

(function applyCase() {
  const c = P.get('case'), pick = id => { S.id = id; };
  if (c === 'search') S.q = 'досветк';
  if (c === 'nothing') S.q = 'переезд офиса';
  if (c === 'empty') { S.meetings = []; S.id = null; }
  if (c === 'select') ['m06', 'm08', 'm09'].forEach(i => S.sel.add(i));
  if (c === 'rec' || c === 'ending') pick('m01');
  if (c === 'ending') S.end = 14;
  if (c === 'work') pick('m02');
  if (c === 'err') pick('m04');
  if (c === 'silent') pick('m07');
  if (c === 'noaudio') pick('m18');
  if (c === 'untitled') pick('m05');
  if (c === 'crowd') pick('m19');
  if (c === 'nosplit') pick('m20');
  if (c === 'person') { S.person = 'Марина Осокина'; S.q = 'смен'; }
  /* Голос Льва звучал и в двух прошлых встречах, имени там ещё нет */
  if (c === 'voices') {
    const m = byId('m03'); m.altHidden = true; m.speakers.s1.auto = true; Object.assign(m.speakers.s3, { like: 'Лев Гречишников', vid: 'v7' });
    Object.assign(byId('m09').speakers.s2, { name: null, n: 2, vid: 'v7' }); byId('m05').speakers.s1.vid = 'v7';
  }
  if (PAIRS[c]) { S.meetings.splice(S.meetings.findIndex(m => m.id === 'm06'), 0, ...structuredClone(PAIRS[c])); pick(PAIRS[c][0].id); }
})();

/* ---------- Обновление Reco ----------
   none, ready — скачано, offer — ждёт нажатия, load — скачивается, wait — ждёт конца записи, install — ставится, fail — не вышло */
const UPD = { now: '0.1.0', next: '0.2.0', size: 20, pct: 40, at: 'сегодня в 15:02', look: { update: 'ready', 'upd-ready': 'ready', 'upd-offer': 'offer', 'upd-load': 'load', 'upd-wait': 'wait', 'upd-fail': 'fail' }[P.get('case')] || 'none' };
/* Кнопка в заголовке окна: видна, только когда есть новая версия */
const updBtn = () => ({
  ready: `<button class="btn accent upd" data-act="upd" title="Поставить Reco ${UPD.next}. Займёт несколько секунд, окно откроется снова">${ic('refresh', 's14')}<span>Обновить</span></button>`,
  offer: `<button class="btn accent upd" data-act="upd" title="Скачать и поставить Reco ${UPD.next}, ${UPD.size} МБ">${ic('download', 's14')}<span>Обновить</span></button>`,
  load: `<span class="upd c2 num" title="Скачивается Reco ${UPD.next}">${RING}<b class="js-upd">${Math.round(UPD.pct)} %</b></span>`,
  wait: `<span class="upd c2" title="Reco ${UPD.next} поставится сам, когда закончатся запись и обработка">${ic('history', 's14')}<span>После записи</span></span>`,
  install: `<span class="upd c2">${RING}<span>Обновляю…</span></span>`,
  fail: `<button class="btn upd" data-act="upd" title="Reco ${UPD.next} не поставился. Нажми, чтобы повторить">${ic('warn', 's14')}<span>Повторить</span></button>`,
}[UPD.look] || '');
const updRun = () => {
  UPD.look = 'install'; draw();
  setTimeout(() => { UPD.look = 'none'; UPD.now = UPD.next; draw(); toast('Reco обновлён до ' + UPD.next); }, 1400);
};
setInterval(() => {
  if (UPD.look !== 'load') return;
  UPD.pct = Math.min(100, UPD.pct + .5);
  $$('.js-upd').forEach(e => { e.textContent = Math.round(UPD.pct) + ' %'; });
  $$('.js-updbar').forEach(e => { e.style.width = UPD.pct + '%'; });
  if (UPD.pct >= 100) { UPD.look = 'ready'; draw(); }
}, 400);

const STAGE = { text: 'Расшифровка', voice: 'Разделение по голосам', sum: 'Итоги' };
const isBad = m => m.status === 'err';
const isBusy = m => ['rec', 'work', 'queue', 'net'].includes(m.status);

function statusHtml(m, { quietOk = false, long = false } = {}) {
  switch (m.status) {
    case 'rec': if (S.end !== null) return `<span class="st"><span class="end-dot"></span>Закрою через <span class="num js-end">${S.end} с</span></span>`;
      return `<span class="st rec"><span class="rec-dot"></span>Пишется <span class="num js-rec">${recClock()}</span></span>`;
    case 'work': return `<span class="st">${RING}${STAGE[m.work.stage]} <span class="num js-pct" data-id="${m.id}">${Math.round(m.work.pct)} %</span>${long ? `<span class="c3">${m.work.eta}</span>` : ''}</span>`;
    case 'net': return `<span class="st warn">${ic('wifi', 's14')}Итоги ждут сеть</span>`;
    case 'err': return `<span class="st err">${ic('error', 's14')}${m.err.short}</span>`;
    default: return quietOk ? '' : `<span class="st ok">${ic('check', 's12')}Готово</span>`;
  }
}

/* ---------- Поиск и список ---------- */
const keysOf = (m, name) => Object.keys(m.speakers).filter(k => m.speakers[k].name === name);
/* Люди с известным голосом: сколько встреч и когда последняя. Встречи идут от свежих к старым */
const voices = () => { const all = {}; S.meetings.forEach(m => Object.values(m.speakers).forEach(s => { if (s.name && !s.group) (all[s.name] ??= { name: s.name, n: 0, last: m.date }).n++; })); return Object.values(all); };
function find() {
  const q = norm(S.q.trim());
  return S.meetings.filter(m => (S.app === 'all' || m.app === S.app) &&
    (S.st === 'all' || (S.st === 'ok' && m.status === 'ok') || (S.st === 'busy' && isBusy(m)) || (S.st === 'bad' && isBad(m))))
    .map(m => {
      if (S.person) {
        const own = keysOf(m, S.person), hits = m.lines.map((l, i) => ({ i, t: l[0], who: l[1], text: l[2] })).filter(h => own.includes(h.who) && norm(h.text).includes(q));
        return hits.length ? { m, hits } : null;
      }
      if (!q) return { m, hits: [], where: '' };
      const inTopic = norm(topicOf(m)).includes(q), who = m.people.filter(p => norm(p).includes(q));
      const hits = m.lines.map((l, i) => ({ i, t: l[0], who: l[1], text: l[2] })).filter(h => norm(h.text).includes(q));
      const sum = m.summary ? Object.values(m.summary).flat().filter(t => norm(t).includes(q)) : [];
      return inTopic || who.length || hits.length || sum.length ? { m, hits, inTopic, who, sum } : null;
    }).filter(Boolean);
}
function byDay(rows) {
  const out = [];
  rows.forEach(r => { let d = out.at(-1); if (!d || d.date !== r.m.date) out.push(d = { date: r.m.date, rows: [] }); d.rows.push(r); });
  return out;
}
const daySum = d => `${plural(d.rows.length, 'встреча', 'встречи', 'встреч')}, ${dur(d.rows.reduce((a, r) => a + r.m.min, 0))}`;

const searchBox = (ph = S.person ? 'Слова из реплик этого человека' : 'Тема, участник или слова из разговора') => `
  <div class="search" role="search">
    <input class="field" id="q" data-k="q" type="text" placeholder="${ph}" value="${esc(S.q)}" aria-label="Поиск по записям" autocomplete="off" spellcheck="false">
    ${S.q ? `<button class="btn subtle icon small clear" data-act="clear-q" title="Очистить" aria-label="Очистить">${ic('x', 's12')}</button>` : ''}
    ${ic('search')}
  </div>`;
const appSelect = () => `<select class="select ${S.app !== 'all' ? 'set' : ''}" data-set="app" data-k="app" aria-label="Программа">
  <option value="all">Все программы</option>${Object.entries(APPS).filter(([k]) => S.meetings.some(m => m.app === k)).map(([k, a]) => `<option value="${k}" ${S.app === k ? 'selected' : ''}>${a.name}</option>`).join('')}</select>`;
const stSelect = () => `<select class="select ${S.st !== 'all' ? 'set' : ''}" data-set="st" data-k="st" aria-label="Состояние">
  ${[['all', 'Любое состояние'], ['ok', 'Готово'], ['busy', 'В работе'], ['bad', 'Нужна помощь']].map(([k, t]) => `<option value="${k}" ${S.st === k ? 'selected' : ''}>${t}</option>`).join('')}</select>`;
const caps = () => `<div class="caps"><button class="cap" title="Свернуть" aria-label="Свернуть" tabindex="-1">${g('min')}</button><button class="cap" title="Развернуть" aria-label="Развернуть" tabindex="-1">${g('max')}</button><button class="cap close" title="Закрыть" aria-label="Закрыть" tabindex="-1">${g('close')}</button></div>`;

const nothingFound = () => `<div class="empty">${ic('search')}
  <h2 class="t-subtitle">${S.q ? `По запросу «${esc(S.q)}» ничего нет` : 'С такими фильтрами записей нет'}</h2>
  <p>${S.person ? `Искал только в репликах: ${esc(S.person)}.` : S.q ? 'Поиск смотрит темы, участников, итоги и расшифровки. Попробуй часть слова: «смет» найдёт и «смета», и «сметы».' : 'Выбери другую программу или состояние.'}</p>
  <button class="btn" data-act="reset">Сбросить поиск и фильтры</button></div>`;
const noMeetings = () => `<div class="empty">${ic('mic')}
  <h2 class="t-subtitle">Записей пока нет</h2>
  <p>Reco ждёт созвон в программах «Переговорка», «Перекличка» и «Голубь». Запись начнётся сама, когда программа займёт микрофон.</p>
  <div class="row-flex wrap" style="justify-content:center"><button class="btn accent" data-act="rec-now">Записать сейчас</button><a class="btn" href="${page('settings.html', { s: 'apps' })}">Выбрать программы</a></div></div>`;

/* ---------- Куски экрана встречи ---------- */
const topicHtml = (m, cls = 't-subtitle') => S.edit === 'topic'
  ? `<textarea class="field ${cls}" id="topic" data-k="topic" rows="2" aria-label="Тема встречи">${esc(m.topic || '')}</textarea>`
  : `<h1 class="${cls}"><button class="topic-edit" data-act="topic" title="Изменить тему">${m.topic ? hl(m.topic, S.q) : '<span class="c3">Без темы, нажми, чтобы назвать</span>'}${ic('edit')}</button></h1>`;

const metaHtml = m => `<span class="row-flex wrap c2" style="gap:4px 8px">${appIco(m.app)}<span>${APPS[m.app].name}</span><span class="c3">·</span><span class="num">${dayName(m.date)}, ${dayMonth(m.date)}, ${span(m)}</span>${m.status === 'rec' ? '' : `<span class="c3">·</span><span>${dur(m.min)}</span>`}</span>`;

const peopleHtml = m => m.people.length ? `<span class="c2">${ic('people', 's14')}&ensp;${m.people.map(p => hl(p, S.q)).join(', ')}</span>` : `<span class="c3">${ic('people', 's14')}&ensp;В календаре встречи на это время нет</span>`;

const swapHtml = m => !m.alt || m.altHidden ? '' : `<div class="infobar">${ic('calendar')}
  <div>На это же время в календаре есть «${esc(m.alt.topic)}» <span class="c2 num">${m.alt.time}</span></div>
  <div class="acts"><button class="btn small" data-act="swap">${ic('swap', 's14')}Это она</button><button class="btn subtle icon small" data-act="swap-hide" title="Скрыть подсказку" aria-label="Скрыть подсказку">${ic('x', 's12')}</button></div></div>`;

/* Reco узнал голос, но не уверен: спрашивает один раз */
const likeHtml = m => Object.entries(m.speakers).filter(([, s]) => s.like && !s.name).slice(0, 1).map(([k, s]) => `<div class="infobar">${ic('people')}
  <div>${spk(m, k)}: похоже, это <b class="t-strong">${esc(s.like)}</b></div>
  <div class="acts">${m.noaudio ? '' : `<button class="btn small js-say" data-act="voice" data-arg="${k}" title="Послушать голос" style="min-width:122px">${ic('play', 's14')}<span>Послушать</span></button>`}<button class="btn small accent" data-act="who-set" data-sp="${k}" data-arg="${esc(s.like)}">Да</button><button class="btn small" data-act="voice-no" data-arg="${k}">Нет</button></div></div>`).join('');

const errHtml = m => {
  if (m.status === 'err') return `<div class="infobar err">${ic('error')}<div><b class="t-strong">${m.err.title}.</b> ${m.err.text}</div>
    <div class="acts">${m.err.acts.map(([t, a, c]) => `<button class="btn small ${c}" data-act="${a}">${t}</button>`).join('')}</div></div>`;
  if (m.status === 'net') return `<div class="infobar warn">${ic('wifi')}<div><b class="t-strong">Итоги ждут сеть.</b> Появится подключение, Reco сделает их сам. Расшифровку можно читать.</div>
    <div class="acts"><button class="btn small" data-act="fix">Попробовать сейчас</button></div></div>`;
  return '';
};

function summaryHtml(m) {
  if (!m.summary || (m.status !== 'ok')) {
    if (m.status === 'work') return stagesHtml(m);
    if (m.status === 'net') return `<div class="empty" style="min-height:220px">${ic('wifi')}<p>Итогов пока нет, ждём подключения к сети.</p></div>`;
    if (m.partial) return `<div class="empty" style="min-height:220px">${ic('nosound')}<p>Для итогов нужны слова собеседников, а в записи есть только твой микрофон.</p><button class="btn" data-act="force-sum">Сделать итоги по микрофону</button></div>`;
    return `<div class="empty" style="min-height:220px">${ic('page')}<p>Итоги появятся здесь, когда их удастся подготовить.</p></div>`;
  }
  const s = m.summary;
  if (S.editSum) return `<div class="summary">${SUMMARY_HEADS.map(([k, h]) => `<h3>${h}</h3><textarea class="field edit-area" data-sum="${k}" rows="${k === 'about' ? 4 : Math.max(2, s[k].length * 2)}" aria-label="${h}">${esc(k === 'about' ? s[k] : s[k].join('\n'))}</textarea>`).join('')}
    <p class="t-caption c3" style="margin:12px 0">Каждая строка станет отдельным пунктом. Заголовки закреплены: по ним итоги читают другие программы.</p>
    <div class="row-flex"><button class="btn accent" data-act="sum-save">Сохранить</button><button class="btn" data-act="sum-cancel">Отменить</button></div></div>`;
  return `<div class="summary selectable">${SUMMARY_HEADS.map(([k, h]) => k === 'about' ? `<h3>${h}</h3><p>${hl(s[k], S.q)}</p>` : `<h3>${h}</h3>${s[k].length ? `<ul>${s[k].map(t => `<li>${hl(t, S.q)}</li>`).join('')}</ul>` : '<p class="c3">Нет</p>'}`).join('')}</div>`;
}

const STAGE_ORDER = ['text', 'voice', 'sum'];
function stagesHtml(m) {
  const at = STAGE_ORDER.indexOf(m.work.stage);
  const row = (icon, name, right) => `<div class="stage">${icon}<span>${name}</span><span class="c2">${right}</span></div>`;
  return `<div class="stages">${row(`<i class="ic" style="color:var(--success)">${g('ok')}</i>`, 'Запись', dur(m.min))}
    ${STAGE_ORDER.map((s, i) => i < at ? row(`<i class="ic" style="color:var(--success)">${g('ok')}</i>`, STAGE[s], 'готово') : i === at
    ? `<div class="stage">${RING}<span>${STAGE[s]}<span class="progress" style="display:block;margin-top:6px"><i class="js-bar" data-id="${m.id}" style="width:${m.work.pct}%"></i></span></span><span class="c2 num js-pct" data-id="${m.id}">${Math.round(m.work.pct)} %</span></div>`
    : row(`<i class="ic c3">${g('history')}</i>`, STAGE[s], 'дальше')).join('')}</div>
    <p class="t-caption c3" style="margin-top:12px">${cap(m.work.eta)}. Окно можно закрыть, пришлю уведомление.</p>`;
}

const recBody = (m, levels = true) => `<div class="empty">
  <div class="t-title num ${S.end === null ? 'js-rec' : ''}" style="font-size:40px;line-height:52px">${recClock()}</div>
  ${S.end !== null ? `<div style="width:min(340px,100%);margin:8px 0">${endingHtml()}</div>` : levels ? `<div style="width:min(340px,100%);display:grid;gap:10px;margin:8px 0">${meters()}</div>` : ''}
  <p>Расшифровка начнётся после созвона. Тему можно поправить уже сейчас.</p>
  <div class="row-flex wrap" style="justify-content:center"><button class="btn stop" data-act="rec-stop">${ic('stop', 's14')}Стоп</button><button class="btn" data-act="rec-drop">Не сохранять эту встречу</button></div></div>`;
/* Отсчёт стоит на месте дорожек: главное сейчас — когда закроется запись */
const TAIL = 20;
const endingHtml = () => `<div class="ending" role="status"><span class="t-strong">Созвон закончился</span>
  <span class="c2">Закрою запись через <span class="num js-end">${S.end} с</span></span><div class="progress"><i class="js-endbar" style="width:${S.end / TAIL * 100}%"></i></div></div>`;
const meters = () => `<div class="meter mic">${ic('mic', 's14')}<span>Микрофон</span><span class="bar"><i class="js-lvl" data-src="mic"></i></span></div>
  <div class="meter call">${ic('volume', 's14')}<span>Звонок</span><span class="bar"><i class="js-lvl" data-src="call"></i></span></div>`;

const whoBtn = (m, k) => {
  const known = k === 'me' || (m.speakers[k]?.name && !m.speakers[k].group);
  return k === 'me' ? `<span class="t-strong sp-me">Я</span>` : `<button class="who sp-${k} ${known ? '' : 'unknown'}" data-act="who" data-sp="${k}" title="${known ? 'Исправить имя' : m.speakers[k]?.group ? 'Голоса не разделены' : 'Назвать собеседника'}">${hl(spk(m, k), S.q)}</button>`;
};

/* ---------- Послушать голос ----------
   Играет фразу собеседника и останавливается. Повторное нажатие берёт следующую. Проигрыватель возвращается туда, где стоял.
   Сначала фразы подлиннее: по ним проще узнать человека. */
const SAY = 8;
const samples = (m, k) => speech(m).filter(s => s.k === k).sort((x, y) => (y.b - y.a) - (x.b - x.a)).slice(0, 5);
const sampleOf = (m, k) => { const all = samples(m, k); return all[(S.said[k] || 0) % all.length]; };
const canSay = (m, k) => !m.noaudio && k !== 'me' && !m.speakers[k].group && samples(m, k).length > 0;
const sayBtn = (m, k) => canSay(m, k) ? `<button class="say js-say" data-act="voice" data-arg="${k}" data-k="say-${k}" title="Послушать голос" aria-label="Послушать голос: ${esc(spk(m, k))}">${ic('play', 's12')}</button>` : '';
const quote = (m, k) => { const all = samples(m, k), n = (S.said[k] || 0) % all.length, s = all[n]; return `<span class="clamp2">«${esc(s.t)}»</span><span class="t-caption c3 num">${clock(s.a)}, фраза ${n + 1} из ${all.length}</span>`; };
const paintSay = () => $$('.js-say').forEach(e => { const on = S.say?.k === e.dataset.arg; e.classList.toggle('on', on); $('.ic', e).textContent = g(on ? 'stop' : 'play'); const t = $('span', e); if (t) t.textContent = on ? 'Остановить' : 'Послушать'; });
function stopSay() { const { k, back, on } = S.say; S.say = null; S.said[k] = (S.said[k] || 0) + 1; playFrom(back, on); paintSay(); const q = $('.js-quote'); if (q?.dataset.arg === k) q.innerHTML = quote(cur(), k); }

/* Проигрыватель: полоса двух дорожек, вверх микрофон, вниз звонок */
const playBtn = (cls = '') => `<button class="btn icon ${cls} js-play" data-act="play" data-k="play" title="Слушать (Ctrl+Пробел)" aria-label="Слушать">${ic(S.play.on ? 'pause' : 'play')}</button>`;
const audioTill = m => m.noaudio ? '' : dayMonth(addDays(m.date, 14));
const waveHtml = (m, h = 40) => `<div class="wave" data-wave="${m.id}" style="height:${h}px" role="slider" tabindex="0" aria-label="Место в записи" aria-valuemin="0" aria-valuemax="${m.min * 60}" aria-valuenow="0"><canvas></canvas><span class="head"></span></div>`;
const noAudioHtml = m => `<div class="row-flex c2">${ic('nosound', 's14')}<span>Звук удалён ${dayMonth(addDays(m.date, 14))}, через 14 дней после встречи. Расшифровка и итоги остались.</span></div>`;
const rateBtn = () => `<button class="btn subtle js-rate num" data-act="rate" title="Скорость">${String(S.play.rate).replace('.', ',')}×</button>`;

/* ---------- Дорожки по людям, общие для А и В ----------
   limit — сколько дорожек видно сразу: я, самые говорящие и общая дорожка остальных.
   follow — нажатие ведёт и к месту в звуке, и к реплике в расшифровке. */
const speech = m => m.lines.map((l, i) => ({ i, k: l[1], a: l[0], b: Math.min(m.min * 60, (m.lines[i + 1]?.[0] ?? l[0] + 15) - 3), t: l[2] }));
const speechLen = (seg, keys) => seg.filter(s => keys.includes(s.k)).reduce((x, s) => x + s.b - s.a, 0);
const byTalk = (m, seg = speech(m)) => Object.keys(m.speakers).sort((x, y) => speechLen(seg, [y]) - speechLen(seg, [x]));
const hiddenLanes = (m, limit) => { const o = byTalk(m); return o.length + 1 > limit ? o.slice(limit - 2) : []; };
function lanesHtml(m, { limit = Infinity, axis = true, follow = false } = {}) {
  const total = m.min * 60, seg = speech(m), short = limit < Infinity, others = short ? byTalk(m, seg) : Object.keys(m.speakers);
  const len = keys => speechLen(seg, keys), all = len(['me', ...others]) || 1;
  const many = others.length + 1 > limit, rest = many && !S.lanesOpen ? hiddenLanes(m, limit) : [], shown = others.slice(0, others.length - rest.length);
  const rows = ['me', ...shown].map(k => ({ keys: [k], name: (!short ? '' : k !== 'me' ? sayBtn(m, k) : m.noaudio ? '' : '<span class="say-gap"></span>') + whoBtn(m, k) + (!short || k === 'me' ? '' : !m.speakers[k].name ? ic('edit', 's12') : m.speakers[k].auto ? `<span class="heard" title="Имя поставлено по голосу">${ic('mic', 's12')}</span>` : '') }));
  if (short && m.partial) rows.push({ keys: [], name: '<span class="c2">Собеседники</span>', note: 'звук не записан' });
  if (many) rows.push(rest.length ? { keys: rest, name: `<button class="lane-more" data-act="lanes-more" data-k="lanes" aria-expanded="false">${ic('down', 's12')}Ещё ${plural(rest.length, 'человек', 'человека', 'человек')}</button>` }
    : { keys: [], fold: true, name: `<button class="lane-more" data-act="lanes-more" data-k="lanes" aria-expanded="true">${ic('up', 's12')}Свернуть</button>` });
  const step = m.min > 100 ? 30 : m.min > 40 ? 10 : 5, tip = s => `${clock(s.a)} ${follow ? esc(spk(m, s.k)) + ': ' : ''}${esc(s.t.slice(0, 90))}…`;
  return `<div class="lane-names">${rows.map(r => `<div>${r.name}${r.keys.length ? `<span class="pc num">${Math.round(len(r.keys) / all * 100)} %</span>` : ''}</div>`).join('')}</div>
    <div class="wave" ${follow ? 'data-follow data-k="wave"' : ''} role="slider" tabindex="0" aria-label="Место в записи" aria-valuemin="0" aria-valuemax="${total}" aria-valuenow="0">${rows.map(r => `<div class="track ${r.fold ? 'fold' : ''}">${r.note ? `<span class="t-caption c3">${r.note}</span>` : ''}${seg.filter(s => r.keys.includes(s.k)).map(s => `<i class="bg-${r.keys.length > 1 ? 'rest' : s.k}" data-seg="${s.i}" style="left:${s.a / total * 100}%;width:${(s.b - s.a) / total * 100}%" title="${tip(s)}"></i>`).join('')}</div>`).join('')}${axis ? `<div class="axis num">${Array.from({ length: Math.floor((m.min - step * .5) / step) + 1 }, (_, i) => `<span style="left:${i * step / m.min * 100}%">${i * step ? clock(i * step * 60) : '0:00'}</span>`).join('')}</div>` : ''}<span class="head"></span></div>`;
}
/* До расшифровки людей ещё нет, есть только две записанные дорожки */
const rawLanes = (m, h) => `<div class="lane-names"><div>${ic('mic', 's14')}Микрофон</div><div>${ic('volume', 's14')}Звонок</div></div>${m.status === 'rec' ? `<div class="wave" data-live style="height:${h}px" title="Последние минуты записи"><canvas></canvas></div>` : waveHtml(m, h)}`;

/* ---------- Отрисовка ---------- */
function draw() {
  const root = $('#app'), scr = {};
  $$('[data-scroll]', root).forEach(e => { scr[e.dataset.scroll] = e.scrollTop; });
  const f = document.activeElement, key = f?.dataset?.k, caret = key && 'selectionStart' in f ? [f.selectionStart, f.selectionEnd] : null;
  root.innerHTML = View.render();
  $$('[data-scroll]', root).forEach(e => { if (scr[e.dataset.scroll]) e.scrollTop = scr[e.dataset.scroll]; });
  if (key) { const n = $(`[data-k="${key}"]`, root); if (n) { n.focus({ preventScroll: true }); if (caret && n.setSelectionRange && caret[0] !== null) n.setSelectionRange(...caret); } }
  View.after?.();
  drawWaves(); syncPlay(true); paintSay(); levels();
}

function rnd(seed) { let x = 0; for (const c of seed) x = (x * 31 + c.charCodeAt(0)) >>> 0; return () => { x = (x * 1664525 + 1013904223) >>> 0; return x / 4294967296; }; }
const lineAt = (m, t) => { let i = -1; m.lines.forEach((l, k) => { if (l[0] <= t) i = k; }); return i; };

/* Столбики двух дорожек: each возвращает высоту вверх и вниз от 0 до 1 и яркость */
function bars(w, each) {
  const c = $('canvas', w), W = w.clientWidth, H = w.clientHeight; if (!W) return;
  const k = devicePixelRatio || 1; c.width = W * k; c.height = H * k;
  const x = c.getContext('2d'), css = getComputedStyle(document.documentElement), mid = H / 2;
  x.scale(k, k);
  for (let px = 0; px < W; px += 4) {
    const [up, dn, alpha] = each(px, W).map((v, i) => i < 2 ? v * (mid - 2) : v);
    x.globalAlpha = alpha;
    x.fillStyle = css.getPropertyValue('--sp-me'); x.fillRect(px, mid - 1 - up, 2.4, up);
    x.fillStyle = css.getPropertyValue('--sp-s2'); x.fillRect(px, mid + 1, 2.4, dn);
  }
}
function drawWaves() {
  $$('[data-wave]').forEach(w => {
    const m = byId(w.dataset.wave); if (!m) return;
    const r = rnd(m.id), total = m.min * 60;
    bars(w, (px, W) => {
      const t = px / W * total, l = m.lines[lineAt(m, t)], me = l ? l[1] === 'me' : r() > .6, a = .25 + r() * .75, hush = .06 + r() * .06;
      return [me ? a : hush, m.partial ? .02 : me ? hush : a, px <= S.play.t / total * W ? 1 : .42];
    });
  });
  drawLive();
}
/* Идёт запись: столбик за полсекунды, свежие справа */
const mix = n => { let x = Math.imul(n + 7, 0x85ebca6b); x = Math.imul(x ^ x >>> 13, 0xc2b2ae35); return ((x ^ x >>> 16) >>> 0) / 4294967296; };
function drawLive() {
  $$('[data-live]').forEach(w => {
    const now = Math.floor((Date.now() - S.recFrom) / 500);
    bars(w, (px, W) => { const i = now - Math.floor((W - px) / 4), me = mix(Math.floor(i / 22)) > .6, a = .25 + mix(i) * .75, hush = .06 + mix(i + 9) * .06; return [me ? a : hush, me ? hush : a, 1]; });
  });
}
setInterval(drawLive, 500);

/* ---------- Проигрывание ---------- */
let lastLine = -2;
function syncPlay(force) {
  const m = cur(); if (!m) return;
  const total = m.min * 60, pc = S.play.t / total * 100;
  $$('.wave .head, .js-head').forEach(h => { h.style.left = pc + '%'; });
  $$('.wave').forEach(w => w.setAttribute('aria-valuenow', Math.round(S.play.t)));
  $$('.js-pt').forEach(e => { e.textContent = clock(S.play.t); });
  $$('.js-play .ic').forEach(e => { e.textContent = g(S.play.on ? 'pause' : 'play'); });
  const i = S.play.t > 0 || S.play.on ? lineAt(m, S.play.t) : -1;
  $$('.lanes [data-seg]').forEach(e => e.classList.toggle('now', +e.dataset.seg === i));
  if (i !== lastLine || force) {
    lastLine = i;
    $$('[data-line]').forEach(e => { const on = +e.dataset.line === i; e.classList.toggle('now', on); if (on && S.play.on && !force && !S.say) e.scrollIntoView({ block: 'center', behavior: 'smooth' }); });
  }
}
function playFrom(t, on = true, say = null) {
  if (S.say || say) { S.say = say; paintSay(); }
  const m = cur();
  if (!m || m.noaudio) { toast('Звук этой встречи уже удалён, остались расшифровка и итоги'); return; }
  S.play.t = Math.max(0, Math.min(m.min * 60 - 1, t)); S.play.on = on; drawWaves(); syncPlay();
}
/* Дорожки в А: место в звуке и реплика рядом. Без звука остаётся переход по расшифровке */
function seek(t, follow) {
  const m = cur(); if (!follow) return playFrom(t, S.play.on);
  if (m.noaudio) { S.play.t = Math.max(0, Math.min(m.min * 60 - 1, t)); syncPlay(); } else playFrom(t, S.play.on);
}
function showLine(i) {
  if (i < 0) return;
  const tabs = $('.pivot'); if (S.tab !== 'text' && tabs && getComputedStyle(tabs).display !== 'none') { S.tab = 'text'; draw(); }
  $(`[data-line="${i}"]`)?.scrollIntoView({ block: 'center' });
}
let waveTick = 0;
setInterval(() => {
  const m = cur();
  if (S.play.on && m) { S.play.t += .1 * S.play.rate; if (S.play.t >= m.min * 60) { S.play.on = false; S.play.t = 0; } if (S.say && S.play.t >= S.say.to) stopSay(); syncPlay(); if (++waveTick % 10 === 0) drawWaves(); }
}, 100);

/* Когда созвон кончился, время стоит: тишина после него в запись не войдёт */
function recClock() { return clock((Date.now() - S.recFrom) / 1000 - (S.end === null ? 0 : TAIL - S.end)); }
let phase = 0;
function levels() {
  phase += .35;
  $$('.js-lvl').forEach(e => { if (e.dataset.src === 'none') { e.style.width = '0'; return; } const talk = e.dataset.src === 'mic' ? Math.sin(phase / 9) > .2 : Math.sin(phase / 9) <= .35; e.style.width = (talk ? 34 + Math.random() * 52 : 2 + Math.random() * 6) + '%'; });
}
setInterval(() => { levels(); }, 120);
setInterval(() => {
  $$('.js-rec').forEach(e => { e.textContent = recClock(); });
  if (S.end !== null) {
    S.end--;
    $$('.js-end').forEach(e => { e.textContent = S.end + ' с'; });
    $$('.js-endbar').forEach(e => { e.style.width = S.end / TAIL * 100 + '%'; });
    if (S.end <= 0) { S.end = null; (Acts.stop || Acts['rec-stop'])(); }
  }
  S.meetings.filter(m => m.status === 'work' && !m.sim).forEach(m => { if (m.work.pct < 98) m.work.pct += .25; });
  paintWork();
}, 1000);
function paintWork() {
  S.meetings.filter(m => m.status === 'work').forEach(m => {
    $$(`.js-pct[data-id="${m.id}"]`).forEach(e => { e.textContent = Math.round(m.work.pct) + ' %'; });
    $$(`.js-bar[data-id="${m.id}"]`).forEach(e => { e.style.width = m.work.pct + '%'; });
  });
}
/* Показ повторного этапа: доходит до конца за несколько секунд */
function simulate(m, stage, done) {
  m.status = 'work'; m.sim = true; m.work = { stage, pct: 0, eta: stage === 'sum' ? 'ещё около 30 секунд' : `ещё около ${Math.max(1, Math.round(m.min / 10))} мин` };
  draw();
  const id = setInterval(() => { m.work.pct = Math.min(100, m.work.pct + 4); paintWork(); if (m.work.pct >= 100) { clearInterval(id); m.sim = false; done(); draw(); } }, 120);
}

/* ---------- Всплывающие ---------- */
let flyout = null, flyFrom = null;
function closeFly(focusBack) { if (flyout) { flyout.remove(); flyout = null; if (focusBack) flyFrom?.focus?.(); } }
function fly(anchor, html, cls = 'panel') {
  closeFly();
  flyout = document.createElement('div'); flyout.className = 'flyout ' + cls; flyout.innerHTML = html; document.body.append(flyout); flyFrom = anchor;
  const a = anchor.getBoundingClientRect ? anchor.getBoundingClientRect() : anchor, b = flyout.getBoundingClientRect();
  let x = a.left, y = a.bottom + 4;
  if (x + b.width > innerWidth - 8) x = Math.max(8, a.right - b.width);
  if (x + b.width > innerWidth - 8) x = innerWidth - b.width - 8;
  if (y + b.height > innerHeight - 8) y = a.top - b.height - 4 > 8 ? a.top - b.height - 4 : Math.max(8, innerHeight - b.height - 8);
  flyout.style.left = x + 'px'; flyout.style.top = y + 'px';
  (flyout.querySelector('[autofocus]') || flyout.querySelector('button, input, select'))?.focus({ preventScroll: true });
  return flyout;
}
const menu = (anchor, items) => fly(anchor, items.map(i => i === '-' ? '<div class="menu-sep"></div>' : i.head ? `<div class="menu-head">${i.head}</div>` : `<button class="menu-item ${i.cls || ''}" data-act="${i.act}" ${i.arg ? `data-arg="${i.arg}"` : ''} ${i.id ? `data-id="${i.id}"` : ''}>${i.icon ? ic(i.icon) : ''}<span>${i.text}</span>${i.hint ? `<span class="hint">${i.hint}</span>` : ''}</button>`).join(''), 'menu');

let smoke = null;
function dialog(html) { closeFly(); smoke?.remove(); smoke = document.createElement('div'); smoke.className = 'smoke'; smoke.innerHTML = `<div class="dialog" role="dialog" aria-modal="true">${html}</div>`; document.body.append(smoke); smoke.querySelector('input, button, select')?.focus(); }
function closeDialog() { smoke?.remove(); smoke = null; }

function toast(text, label, fn) {
  let box = $('.toasts'); if (!box) { box = document.createElement('div'); box.className = 'toasts'; box.setAttribute('role', 'status'); document.body.append(box); }
  const t = document.createElement('div'); t.className = 'toast';
  t.innerHTML = `<span class="grow">${esc(text)}</span>${label ? `<button class="btn small">${label}</button>` : ''}<button class="btn subtle icon small" aria-label="Закрыть">${ic('x', 's12')}</button>`;
  const kill = () => t.remove(); t.lastElementChild.onclick = kill;
  if (label) t.children[1].onclick = () => { kill(); fn(); };
  box.replaceChildren(t); setTimeout(kill, 7000);
}
const keep = m => { const copy = structuredClone(m); return () => { Object.keys(m).forEach(k => delete m[k]); Object.assign(m, copy); draw(); }; };

/* ---------- Действия ---------- */
function openMeeting(id, line) {
  if (id !== S.id) { S.say = null; S.said = {}; S.play.t = 0; S.play.on = false; S.lanesOpen = false; }
  S.id = id; S.page = 'meeting'; S.edit = null; S.editSum = false; draw(); View.opened?.();
  if (line != null) gotoLine(line); else showFirstHit();
}
/* При поиске расшифровка сразу стоит на первом найденном месте */
function showFirstHit() {
  const m = cur(), q = norm(S.q.trim()); if (!m || !q) return;
  const i = m.lines.findIndex(l => norm(l[2]).includes(q) && (!S.person || keysOf(m, S.person).includes(l[1]))); if (i < 0) return;
  $(`[data-line="${i}"]`)?.scrollIntoView({ block: 'center' });
}
function gotoLine(i) { S.tab = 'text'; draw(); const e = $(`[data-line="${i}"]`); if (e) { e.scrollIntoView({ block: 'center' }); e.classList.add('flash'); setTimeout(() => e.classList.remove('flash'), 1600); } }
function pick(id, ev) {
  const order = find().map(r => r.m.id);
  if (ev?.shiftKey && S.anchor) { const [a, b] = [order.indexOf(S.anchor), order.indexOf(id)].sort((x, y) => x - y); order.slice(a, b + 1).forEach(i => S.sel.add(i)); }
  else { S.sel.has(id) ? S.sel.delete(id) : S.sel.add(id); S.anchor = id; }
  draw();
}
const targets = el => el.dataset.arg === 'sel' ? [...S.sel] : [el.dataset.id || S.id];

const Acts = {
  'upd': () => updRun(),
  'open': (el, ev) => { if (ev.ctrlKey || ev.shiftKey || (S.sel.size && View.tapSelects)) return pick(el.dataset.id, ev); openMeeting(el.dataset.id, el.dataset.goto); },
  'back': () => { S.page = 'list'; S.play.on = false; draw(); },
  'pick': (el, ev) => pick(el.dataset.id, ev),
  'sel-clear': () => { S.sel.clear(); draw(); },
  'sel-all': () => { find().forEach(r => S.sel.add(r.m.id)); draw(); },
  'clear-q': () => { S.q = ''; draw(); $('#q')?.focus(); },
  'person': el => { S.person = el.dataset.arg || null; S.q = ''; S.page = 'list'; closeFly(); draw(); $('#q')?.focus(); },
  'reset': () => { S.q = ''; S.person = null; S.app = S.st = 'all'; draw(); },
  'only': el => { S.app = 'all'; S.st = 'all'; if (el.dataset.arg.startsWith('app:')) S.app = el.dataset.arg.slice(4); if (el.dataset.arg === 'bad') S.st = 'bad'; if (el.dataset.arg === 'busy') S.st = 'busy'; S.page = 'list'; draw(); },
  'tab': el => { S.tab = el.dataset.arg; draw(); },
  'lanes-more': () => { S.lanesOpen = !S.lanesOpen; draw(); },
  'hide-list': () => { S.hideList = !S.hideList; draw(); },
  'voice': el => {
    const m = cur(), k = el.dataset.arg; if (S.say?.k === k) return stopSay();
    if (S.say) stopSay();
    const s = sampleOf(m, k), back = S.play.t, on = S.play.on;
    playFrom(s.a, true, { k, to: Math.min(s.b, s.a + SAY), back, on });
    const q = $('.js-quote'); if (q?.dataset.arg === k) q.innerHTML = quote(m, k);
  },
  'voice-no': el => { const m = cur(), back = keep(m); m.speakers[el.dataset.arg].like = null; draw(); toast('Больше не предложу это имя здесь', 'Вернуть', back); },
  'voice-yes': el => { cur().speakers[el.dataset.arg].auto = false; closeFly(); draw(); toast('Имя подтверждено, голос запомнен точнее'); },
  'play': () => { if (S.say) return stopSay(); const m = cur(); playFrom(S.play.t, !S.play.on); if (m.noaudio) S.play.on = false; },
  'line': (el, ev) => { if (getSelection().toString()) return; playFrom(cur().lines[+el.closest('[data-line]').dataset.line][0]); },
  'seek': el => { closeFly(); playFrom(+el.dataset.arg); },
  'skip': el => playFrom(S.play.t + +el.dataset.arg, S.play.on),
  'rate': () => { const r = [1, 1.25, 1.5, 2]; S.play.rate = r[(r.indexOf(S.play.rate) + 1) % r.length]; $$('.js-rate').forEach(e => { e.textContent = String(S.play.rate).replace('.', ',') + '×'; }); },

  'topic': () => { S.edit = 'topic'; draw(); const t = $('#topic'); t.focus(); t.select(); },
  'swap': () => { const m = cur(), back = keep(m), old = { topic: m.topic, time: span(m), cal: m.cal, people: m.people }; m.topic = m.alt.topic; m.people = m.alt.people; m.alt = old; draw(); toast('Тема и участники заменены', 'Вернуть', back); },
  'swap-hide': () => { cur().altHidden = true; draw(); },
  'who': el => {
    const m = cur(), k = el.dataset.sp, sp = m.speakers[k], n = m.lines.filter(l => l[1] === k).length;
    if (sp.group) return fly(el, `<div style="width:292px;display:grid;gap:12px"><div class="t-strong">Голоса не разделены</div><p class="c2">Все собеседники собраны в одной дорожке. Раздели их по голосам, и каждого можно будет назвать.</p><button class="btn accent" data-act="split">Разделить по голосам</button></div>`);
    const used = Object.values(m.speakers).map(s => s.name), pool = (sp.guess?.length ? sp.guess : m.people).filter(p => !used.includes(p) && p !== sp.like);
    const one = p => `<button class="btn" style="justify-content:flex-start" data-act="who-set" data-sp="${k}" data-arg="${esc(p)}">${ic('person', 's14')}${esc(p)}</button>`;
    fly(el, `<div style="width:292px;display:grid;gap:12px"><div class="t-strong">${sp.name ? 'Исправить имя' : 'Кто это?'}</div>
      ${canSay(m, k) ? `<div class="say-row"><button class="btn icon js-say" data-act="voice" data-arg="${k}" title="Послушать голос" aria-label="Послушать голос">${ic('play')}</button><div class="js-quote" data-arg="${k}">${quote(m, k)}</div></div>` : ''}
      ${sp.auto ? `<div class="row-flex" style="justify-content:space-between"><span class="c2">Имя поставлено по голосу</span><button class="btn small" data-act="voice-yes" data-arg="${k}">${ic('check', 's12')}Верно</button></div>` : ''}
      ${sp.like && !sp.name ? `<div style="display:grid;gap:4px"><span class="t-caption c2">Похож по голосу</span>${one(sp.like)}</div>` : ''}
      ${pool.length ? `<div style="display:grid;gap:4px"><span class="t-caption c2">Участники встречи, ещё не узнанные</span>${pool.map(one).join('')}</div>` : ''}
      <label style="display:grid;gap:4px"><span class="t-caption c2">${pool.length ? 'Или другое имя' : 'Имя'}</span><input class="field" id="who-name" data-sp="${k}" value="${esc(sp.name || '')}" placeholder="Имя и фамилия"></label>
      <span class="t-caption c2">Имя поменяется во всей встрече: ${plural(n, 'реплика', 'реплики', 'реплик')} и итоги. Reco запомнит голос и подпишет его в других встречах.</span>
      <button class="btn accent" data-act="who-set" data-sp="${k}">Применить</button>
      ${sp.name ? `<button class="btn" data-act="person" data-arg="${esc(sp.name)}">${ic('search', 's14')}Все реплики этого человека</button>` : ''}</div>`);
    paintSay();
  },
  'who-set': el => {
    const m = cur(), k = el.dataset.sp, name = (el.dataset.arg || $('#who-name')?.value || '').trim(); if (!name) return;
    const back = keepAll(), was = spk(m, k), { vid } = m.speakers[k];
    const put = (x, key, auto) => {
      const old = spk(x, key); Object.assign(x.speakers[key], { name, auto, like: null });
      if (x.summary) for (const h in x.summary) x.summary[h] = Array.isArray(x.summary[h]) ? x.summary[h].map(t => t.replaceAll(old, name)) : x.summary[h].replaceAll(old, name);
    };
    /* Тот же голос без имени в других встречах подписывается сразу */
    const more = vid ? S.meetings.filter(x => x !== m).flatMap(x => Object.keys(x.speakers).filter(q => x.speakers[q].vid === vid && !x.speakers[q].name).map(q => [x, q])) : [];
    put(m, k, false); more.forEach(([x, q]) => put(x, q, true));
    closeFly(); draw(); toast(`${was} теперь ${name}${more.length ? `, и ещё в ${plural(more.length, 'прошлой встрече', 'прошлых встречах', 'прошлых встречах')}` : ''}`, 'Вернуть', back);
  },
  'split': () => { const m = cur(); closeFly(); simulate(m, 'voice', () => { m.status = 'ok'; m.lines.forEach(l => { if (l[3]) l[1] = l[3]; }); m.speakers = m.split; delete m.split; toast('Голоса разделены, проверь имена'); }); },
  'sum-edit': () => { S.editSum = true; S.tab = 'sum'; draw(); $('[data-sum]')?.focus(); },
  'sum-cancel': () => { S.editSum = false; draw(); },
  'sum-save': () => { const m = cur(), back = keep(m); $$('[data-sum]').forEach(t => { const v = t.value.trim(); m.summary[t.dataset.sum] = t.dataset.sum === 'about' ? v : v.split('\n').map(x => x.trim()).filter(Boolean); }); S.editSum = false; draw(); toast('Итоги сохранены', 'Вернуть', back); },

  'more': el => { const m = byId(el.dataset.id || S.id), before = beforeOf(m); menu(el, [
    { icon: 'copy', text: 'Копировать итоги', act: 'copy', id: el.dataset.id }, { icon: 'export', text: 'Экспорт…', act: 'export', id: el.dataset.id }, { icon: 'refresh', text: 'Повторить этап…', act: 'retry', id: el.dataset.id },
    { icon: 'openfolder', text: 'Открыть папку встречи', act: 'folder', id: el.dataset.id },
    ...(canCut(m) || before ? ['-'] : []),
    ...(canCut(m) ? [{ icon: 'cut', text: 'Разделить здесь…', hint: m.id === S.id && S.play.t ? clock(S.play.t) : '', act: 'cut', id: m.id }] : []),
    ...(before ? [{ icon: 'merge', text: 'Объединить с предыдущей…', hint: before.start, act: 'merge', id: m.id }] : []), '-', { icon: 'trash', text: 'Удалить', hint: 'в корзину', act: 'del', id: el.dataset.id, cls: 'danger' }]); },

  /* Разделить: место — где стоит проигрыватель или реплика, на которой открыли меню. Иначе Reco предлагает сам */
  'cut': el => {
    const m = byId(el.dataset.id || S.id), at = el.dataset.arg != null ? +el.dataset.arg : m.id === S.id && S.play.t ? lineAt(m, S.play.t) : guessCut(m);
    S.cut = { id: m.id, i: Math.min(m.lines.length - 1, Math.max(1, at)) }; cutDialog(m.next?.topic || '');
  },
  'cut-move': el => { const m = byId(S.cut.id); S.cut.i = Math.min(m.lines.length - 1, Math.max(1, S.cut.i + +el.dataset.arg)); cutDialog($('#cut-topic').value); $(`[data-act="cut-move"][data-arg="${el.dataset.arg}"]`)?.focus(); },
  'cut-play': () => { const t = byId(S.cut.id).lines[S.cut.i][0]; if (S.cut.id === S.id) playFrom(Math.max(0, t - 5)); },
  'cut-go': () => {
    const m = byId(S.cut.id), { i } = S.cut, t = m.lines[i][0], at = Math.floor(t / 60), topic = $('#cut-topic').value.trim() || null, back = keepAll();
    const b = { ...structuredClone(m), id: m.id + 'b', start: fromMin(toMin(m.start) + at), min: m.min - at, topic, people: m.next?.people || [], lines: m.lines.slice(i).map(l => [l[0] - t, ...l.slice(1)]), next: null };
    closeDialog(); S.play = { ...S.play, t: 0, on: false };
    Object.assign(m, { min: at, lines: m.lines.slice(0, i), next: null });
    [m, b].forEach((x, n) => { x.speakers = Object.fromEntries(Object.entries(x.speakers).filter(([k]) => x.lines.some(l => l[1] === k))); again(x, m.parts?.[n]); });
    S.meetings.splice(S.meetings.indexOf(m), 0, b); draw(); toast('Теперь это две встречи, итоги готовятся', 'Вернуть', back);
  },
  'merge': el => {
    const m = byId(el.dataset.id || S.id), a = beforeOf(m), gap = toMin(m.start) - toMin(a.start) - a.min;
    const part = x => `<div class="card" style="padding:10px 12px;display:grid;gap:2px"><span class="t-caption c2 num">${span(x)}, ${dur(x.min)}</span><span>${esc(topicOf(x))}</span></div>`;
    dialog(`<div class="body"><h2 class="t-subtitle">Объединить в одну встречу?</h2><div style="display:grid;gap:8px">${part(a)}${part(m)}</div>
      <p>Получится <span class="num">${a.start}–${fromMin(toMin(m.start) + m.min)}</span>, тема «${esc(topicOf(a.topic ? a : m))}». ${gap ? `Перерыв между записями, ${dur(gap)}, останется тишиной.` : ''}</p>
      <p class="t-caption c2">Звук и расшифровка соединятся сразу, итоги Reco напишет заново. Имена собеседников останутся.</p></div>
      <div class="foot"><button class="btn accent" data-act="merge-go" data-id="${m.id}">Объединить</button><button class="btn" data-act="dlg-close">Отмена</button></div>`);
  },
  'merge-go': el => {
    const m = byId(el.dataset.id), a = beforeOf(m), back = keepAll(), shift = toMin(m.start) - toMin(a.start), own = {};
    for (const [k, s] of Object.entries(m.speakers)) {
      own[k] = (s.name && Object.keys(a.speakers).find(x => a.speakers[x].name === s.name)) || 's' + (Object.keys(a.speakers).length + 1);
      a.speakers[own[k]] ??= { ...s };
    }
    closeDialog(); a.lines.push(...m.lines.map(l => [l[0] + shift * 60, own[l[1]] || 'me', ...l.slice(2)]));
    Object.assign(a, { min: shift + m.min, topic: a.topic || m.topic, people: [...new Set([...a.people, ...m.people])] });
    S.meetings = S.meetings.filter(x => x !== m); S.id = a.id; S.play = { ...S.play, t: 0, on: false }; again(a, m.whole); draw(); toast('Теперь это одна встреча, итоги готовятся', 'Вернуть', back);
  },
  'copy': el => { const ids = targets(el), ready = ids.filter(i => byId(i).summary && byId(i).status === 'ok'); closeFly(); toast(ready.length ? ids.length > 1 ? `Скопированы итоги: ${plural(ready.length, 'встреча', 'встречи', 'встреч')}` : 'Итоги скопированы' : 'Копировать нечего: итогов ещё нет'); },
  'export': el => { const t = targets(el); dialog(`<div class="body"><h2 class="t-subtitle">Экспорт: ${plural(t.length, 'встреча', 'встречи', 'встреч')}</h2>
      ${[['Итоги', true], ['Расшифровка', true], ['Звук, две дорожки', false]].map(([n, on]) => `<label class="opt"><input class="check" type="checkbox" ${on ? 'checked' : ''}><span>${n}</span></label>`).join('')}
      <label style="display:grid;gap:4px"><span>Формат текста</span><select class="select"><option>Markdown (.md)</option><option>Обычный текст (.txt)</option></select></label></div>
      <div class="foot"><button class="btn accent" data-act="export-go">Сохранить</button><button class="btn" data-act="dlg-close">Отмена</button></div>`); },
  'export-go': () => { closeDialog(); toast('Файлы сохранены в папку «Загрузки»', 'Открыть папку', () => {}); },
  'folder': () => { closeFly(); toast('Откроется папка D:\\Встречи\\2026.12.23-1100'); },
  'del': el => {
    const ids = targets(el), old = [...S.meetings], oldId = S.id; closeFly();
    S.meetings = S.meetings.filter(m => !ids.includes(m.id)); S.sel.clear();
    if (ids.includes(S.id)) { S.id = S.meetings.find(m => m.status === 'ok')?.id || S.meetings[0]?.id; S.page = 'list'; S.play.t = 0; S.play.on = false; }
    draw(); toast(ids.length > 1 ? `В корзине Windows: ${plural(ids.length, 'встреча', 'встречи', 'встреч')}` : 'Встреча в корзине Windows', 'Вернуть', () => { S.meetings = old; S.id = oldId; draw(); });
  },

  'retry': el => {
    const ids = targets(el), m = byId(ids[0]); closeFly();
    const opt = (st) => (st === 'text' ? MODELS.text.map(x => x.name) : MODELS.sum).map(x => `<option>${x}</option>`).join('');
    dialog(`<div class="body"><h2 class="t-subtitle">Повторить этап${ids.length > 1 ? `: ${plural(ids.length, 'встреча', 'встречи', 'встреч')}` : ''}</h2>
      <div style="display:grid;gap:12px" id="retry-stage">
        <label class="opt"><input class="radio" type="radio" name="stage" value="sum" checked><span><span class="t-strong">Итоги</span><br><span class="c2">Расшифровка останется прежней</span></span></label>
        <label class="opt"><input class="radio" type="radio" name="stage" value="text" ${m.noaudio ? 'disabled' : ''}><span><span class="t-strong">Расшифровка, голоса и итоги</span><br><span class="c2">${m.noaudio ? 'Звук уже удалён, расшифровать заново нельзя' : `Около ${Math.max(1, Math.round(m.min / 10))} мин. Имена собеседников нужно будет проверить`}</span></span></label></div>
      <label style="display:grid;gap:4px"><span>Модель</span><select class="select" id="retry-model" data-sum="" data-opts-text="${esc(opt('text'))}" data-opts-sum="${esc(opt('sum'))}">${opt('sum')}</select></label>
      <p class="t-caption c2">Прежний вариант заменится, когда новый будет готов.</p></div>
      <div class="foot"><button class="btn accent" data-act="retry-go" data-ids="${ids.join()}">Повторить</button><button class="btn" data-act="dlg-close">Отмена</button></div>`);
  },
  'retry-go': el => { const st = $('input[name=stage]:checked').value, model = $('#retry-model').value; closeDialog(); S.sel.clear(); el.dataset.ids.split(',').map(byId).filter(m => !['rec', 'work'].includes(m.status)).forEach(m => simulate(m, st, () => finish(m, st))); toast(`${STAGE[st]}: ${model}`); },
  'retry-text': () => { const m = cur(); simulate(m, 'text', () => finish(m, 'text')); },
  'fix': el => { const m = el.dataset.id ? byId(el.dataset.id) : cur(); simulate(m, 'sum', () => finish(m, 'sum')); },
  'later': () => { const m = cur(); m.err.short = 'Итоги будут в 18:00'; m.err.text = 'Reco повторит сам сегодня в 18:00, когда обновится лимит подписки Claude.'; m.err.acts = [['Сделать сейчас через Ollama', 'fix', '']]; draw(); },
  'listen': () => { S.tab = 'text'; playFrom(12); },
  'force-sum': () => { const m = cur(); m.summary = { about: 'Собеседование с кандидатом. Ответы собеседника в запись не попали.', points: ['Заданы вопросы об опыте и о рассаде зимой.'], decisions: [], tasks: ['Я: ответить кандидату до конца недели.'], open: [] }; m.partial = false; simulate(m, 'sum', () => { m.status = 'ok'; }); },
  'dlg-close': closeDialog,

  'rec-stop': () => { const m = byId('m01'); if (!m) return; S.end = null; m.min = Math.max(1, Math.round((Date.now() - S.recFrom) / 60000)); m.status = 'work'; m.work = { stage: 'text', pct: 0, eta: 'ещё около 2 минут' }; draw(); toast('Запись закрыта, началась расшифровка'); },
  'rec-drop': () => dialog(`<div class="body"><h2 class="t-subtitle">Не сохранять эту встречу?</h2><p>Запись остановится, <span class="num js-rec">${recClock()}</span> звука удалится сразу. Вернуть её будет нельзя.</p></div><div class="foot"><button class="btn stop" data-act="rec-drop-go">Удалить запись</button><button class="btn" data-act="dlg-close">Продолжить запись</button></div>`),
  'rec-drop-go': () => { closeDialog(); S.meetings = S.meetings.filter(m => m.id !== 'm01'); if (S.id === 'm01') { S.id = 'm03'; S.page = 'list'; } draw(); toast('Встреча не сохранена'); },
  'rec-now': () => toast('Запись с микрофона началась, она появится в списке'),
  'fly-close': () => closeFly(true),
};
/* ---------- Разделить и объединить ---------- */
const canCut = m => m.status !== 'rec' && m.status !== 'work' && m.lines.length > 1;
/* Предыдущая встреча того же дня, если она кончилась не раньше чем за полчаса */
function beforeOf(m) {
  if (['rec', 'work'].includes(m.status)) return null;
  const end = x => toMin(x.start) + x.min, all = S.meetings.filter(x => x !== m && x.date === m.date && end(x) <= toMin(m.start) + 1).sort((x, y) => end(y) - end(x));
  return all[0] && toMin(m.start) - end(all[0]) <= 30 && !['rec', 'work'].includes(all[0].status) ? all[0] : null;
}
/* Самая долгая пауза рядом с началом следующей встречи в календаре. Когда её там нет, рядом с началом получаса */
function guessCut(m) {
  if (m.next) return m.next.line;
  const near = t => { const x = (toMin(m.start) + t / 60) % 30; return Math.min(x, 30 - x); };
  return m.lines.map((l, i) => i).slice(1).sort((a, b) => near(m.lines[a][0]) - near(m.lines[b][0]))[0];
}
const keepAll = () => { const old = structuredClone(S.meetings), id = S.id; return () => { S.meetings = old; S.id = id; draw(); }; };
/* Итоги пишутся заново. Если встречу за это время вернули, результат не нужен */
const again = (m, summary) => simulate(m, 'sum', () => { m.status = 'ok'; m.summary = summary || m.summary; });
function cutDialog(topic) {
  const m = byId(S.cut.id), { i } = S.cut, t = m.lines[i][0], at = toMin(m.start) + Math.floor(t / 60), phrase = l => `<span class="c2 clamp2">${esc(spk(m, l[1]))}: «${esc(l[2])}»</span>`;
  dialog(`<div class="body"><h2 class="t-subtitle">Разделить на две встречи</h2>
      <div class="card" style="padding:10px 12px;display:grid;gap:4px"><span class="t-caption c2 num">${m.start}–${fromMin(at)}, ${dur(Math.floor(t / 60))}</span><span class="t-strong">${esc(topicOf(m))}</span><span class="t-caption c2">Заканчивается так</span>${phrase(m.lines[i - 1])}</div>
      <div class="row-flex" style="justify-content:space-between;gap:8px"><button class="btn small" data-act="cut-move" data-arg="-1" ${i < 2 ? 'disabled' : ''}>${ic('up', 's12')}Раньше</button>
        ${m.noaudio || m.id !== S.id ? `<span class="num c2">${clock(t)}</span>` : `<button class="btn subtle small" data-act="cut-play" title="Слушать это место">${ic('play', 's12')}<span class="num">${clock(t)}</span></button>`}
        <button class="btn small" data-act="cut-move" data-arg="1" ${i > m.lines.length - 2 ? 'disabled' : ''}>${ic('down', 's12')}Позже</button></div>
      <div class="card" style="padding:10px 12px;display:grid;gap:4px"><span class="t-caption c2 num">${fromMin(at)}–${fromMin(toMin(m.start) + m.min)}, ${dur(m.min - Math.floor(t / 60))}</span>
        <input class="field" id="cut-topic" aria-label="Тема второй встречи" placeholder="Тема второй встречи" value="${esc(topic)}"><span class="t-caption c2">Начинается так</span>${phrase(m.lines[i])}</div>
      <p class="t-caption c2">Звук и расшифровка разделятся сразу, итоги Reco напишет заново. Имена собеседников останутся.</p></div>
      <div class="foot"><button class="btn accent" data-act="cut-go">Разделить</button><button class="btn" data-act="dlg-close">Отмена</button></div>`);
  $('.dialog [data-act="cut-go"]').focus({ preventScroll: true });
}

function finish(m, st) {
  if (m.partial) { m.status = 'err'; m.err = { ...m.err, text: 'Повтор не помог: в дорожке звонка полная тишина с 11:30 до 12:11. Восстановить слова собеседников нельзя.', acts: [['Послушать дорожки', 'listen', '']] }; return; }
  m.status = 'ok'; delete m.err;
  if (!m.summary) m.summary = { about: 'Обсудили условия договора на вывоз зелёных отходов.', points: ['Вывоз раз в неделю.'], decisions: ['Взвешиваем на выезде своими весами.'], tasks: ['Рената Зимородова: внести в договор штраф за пропущенный день.'], open: [] };
  toast(st === 'sum' ? 'Итоги готовы' : 'Расшифровка и итоги готовы');
}

document.addEventListener('click', ev => {
  const el = ev.target.closest('[data-act]');
  if (flyout && !flyout.contains(ev.target)) { const same = el && el === flyFrom; closeFly(); if (same) return; }
  if (smoke && ev.target === smoke) return closeDialog();
  if (el && !el.disabled && Acts[el.dataset.act]) Acts[el.dataset.act](el, ev);
});
document.addEventListener('contextmenu', ev => {
  const l = ev.target.closest('.line[data-line], [data-line]'), m = cur(); if (!l || !m) return;
  ev.preventDefault(); const i = +l.dataset.line, { clientX: x, clientY: y } = ev;
  menu({ left: x, right: x, top: y, bottom: y - 4 }, [...(m.noaudio ? [] : [{ icon: 'play', text: 'Слушать отсюда', act: 'seek', arg: String(m.lines[i][0]) }]),
    ...(i && canCut(m) ? [{ icon: 'cut', text: 'Разделить здесь…', hint: clock(m.lines[i][0]), act: 'cut', arg: String(i) }] : [])]);
});
document.addEventListener('input', ev => {
  const e = ev.target;
  if (e.id === 'q') { S.q = e.value; if (S.page === 'meeting' && View.searchLeaves) S.page = 'list'; draw(); }
  if (e.name === 'stage' && $('#retry-model')) $('#retry-model').innerHTML = $('#retry-model').getAttribute('data-opts-' + e.value);
});
document.addEventListener('change', ev => { const k = ev.target.dataset.set; if (k) { S[k] = ev.target.value; draw(); } });
document.addEventListener('focusout', ev => { if (ev.target.id === 'topic' && S.edit === 'topic') saveTopic(ev.target.value); });
function saveTopic(v) { const m = cur(), back = keep(m); S.edit = null; v = v.replace(/\s+/g, ' ').trim(); if (v === (m.topic || '')) return draw(); m.topic = v || null; draw(); toast('Тема сохранена', 'Вернуть', back); }
document.addEventListener('keydown', ev => {
  if (ev.key === 'Escape') { if (flyout) return closeFly(true); if (smoke) return closeDialog(); if (S.edit) { S.edit = null; return draw(); } if (S.sel.size) { S.sel.clear(); return draw(); } }
  if (ev.target.id === 'topic' && ev.key === 'Enter') { ev.preventDefault(); return saveTopic(ev.target.value); }
  if (ev.target.id === 'who-name' && ev.key === 'Enter') return Acts['who-set']({ dataset: { sp: ev.target.dataset.sp } });
  if (ev.ctrlKey && ['f', 'e', 'а', 'у'].includes(ev.key.toLowerCase()) && $('#q')) { ev.preventDefault(); $('#q').focus(); $('#q').select(); }
  if (ev.ctrlKey && ev.code === 'Space' && cur()) { ev.preventDefault(); Acts.play(); }
  if (ev.target.classList?.contains('wave') && ['ArrowLeft', 'ArrowRight'].includes(ev.key)) { const f = 'follow' in ev.target.dataset; seek(S.play.t + (ev.key === 'ArrowLeft' ? -10 : 10), f); if (f) showLine(lineAt(cur(), S.play.t)); }
});
document.addEventListener('pointerdown', ev => {
  const w = ev.target.closest('.wave'); if (!w || 'live' in w.dataset) return;
  const follow = 'follow' in w.dataset, i = follow ? +(ev.target.closest('[data-seg]')?.dataset.seg ?? -1) : -1, l = cur().lines;
  /* Край отрезка узкий: нажатие по нему не должно попасть в соседнюю реплику */
  const go = (e, first) => { const r = w.getBoundingClientRect(), t = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * cur().min * 60; seek(first && i >= 0 ? Math.max(l[i][0], Math.min(t, (l[i + 1]?.[0] ?? Infinity) - 1)) : t, follow); };
  go(ev, true); const mv = e => go(e), up = () => { removeEventListener('pointermove', mv); removeEventListener('pointerup', up); if (follow) showLine(lineAt(cur(), S.play.t)); };
  addEventListener('pointermove', mv); addEventListener('pointerup', up);
});
addEventListener('resize', () => { closeFly(); View.resize ? View.resize() : drawWaves(); });
