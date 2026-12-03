const view = document.querySelector('#view');
const notice = document.querySelector('#notice');
const vpn = document.querySelector('#vpn');
const links = Array.from(document.querySelectorAll('nav a'));
let token;
let generation = 0;

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function button(label, action) {
  const control = element('button', label);
  control.type = 'button';
  control.onclick = () =>
    Promise.resolve()
      .then(action)
      .catch(() => failure(action));
  return control;
}

function failure(retry) {
  notice.replaceChildren('SAIL could not finish that request. ', button('Retry', retry));
}

async function request(path, options = {}) {
  if (!token) {
    const response = await fetch('/api/guardian/token', {
      cache: 'no-store',
      signal: AbortSignal.timeout(15000),
    });
    if (!response.ok) throw new Error('Authorization unavailable');
    token = (await response.json()).token;
  }
  const {method = 'GET', body, binary, keepalive = false} = options;
  const headers = {Authorization: `Bearer ${token}`};
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const response = await fetch('/api/media' + path, {
    method,
    headers,
    body: JSON.stringify(body),
    keepalive,
    cache: 'no-store',
    signal: AbortSignal.timeout(15000),
  });
  if (response.status === 401) token = null;
  if (!response.ok) {
    const error = await response.json().catch(() => ({}));
    if (response.status === 409 && error.error === 'vpn_down') updateVpn({state: 'down'});
    throw new Error(error.error);
  }
  if (response.status === 204) return null;
  return binary ? response.blob() : response.json();
}

function updateVpn(value, guard) {
  vpn.dataset.state =
    guard === 'paused' && value?.state === 'connected' ? 'down' : value?.state || 'unknown';
  isProtected = vpn.dataset.state === 'connected';
  const labels = {
    connected: ['Protected', value?.country].filter(Boolean).join(' · '),
    down: 'VPN down — downloads paused',
    connecting: 'VPN connecting — downloads paused',
    not_configured: 'VPN not set up',
    unknown: 'VPN status unavailable',
  };
  vpn.textContent = labels[vpn.dataset.state] || labels.unknown;
  document.querySelectorAll('[data-guarded]').forEach(guardControl);
}

async function render() {
  const current = ++generation;
  artObserver.disconnect();
  player?.close();
  clearTimeout(pollTimer);
  refreshVisible = null;
  const route = location.hash.slice(1) || 'home';
  const body = element('div');
  const busy = element('div', 'Loading titles…', 'skeleton');
  body.append(busy);
  const link = links.find((item) => item.hash === location.hash) || links[0];
  for (const entry of links) {
    if (entry === link) entry.setAttribute('aria-current', 'page');
    else entry.removeAttribute('aria-current');
  }
  const heading = element('h2', link.textContent);
  heading.id = 'heading';
  view.replaceChildren(heading, body);
  notice.replaceChildren();
  try {
    const status = await request('/status');
    if (current !== generation) return;
    updateVpn(status.vpn);
    setupCards(status);
    if (route === 'get') getTitles(body);
    else if (route === 'downloads') await downloads(body);
    else if (status.jellyfin?.state !== 'ok') body.replaceChildren();
    else if (route.startsWith('item/')) await detail(body, decodeURIComponent(route.slice(5)));
    else if (route === 'movies' || route === 'shows')
      await library(body, route === 'movies' ? 'movie' : 'series');
    else await home(body);
    if (current !== generation) return;
    let polling = false;
    let lastRefresh = Date.now();
    async function poll() {
      clearTimeout(pollTimer);
      if (polling || current !== generation) return;
      polling = true;
      try {
        if (route === 'downloads') await downloads(body);
        else {
          const data = await request('/downloads');
          if (current !== generation) return;
          updateVpn(data.vpn, data.guard);
          if (
            route === 'home' &&
            !document.hidden &&
            status.jellyfin?.state === 'ok' &&
            Date.now() - lastRefresh >= 30000
          ) {
            lastRefresh = Date.now();
            await home(body);
          }
        }
      } catch {
        if (current !== generation) return;
        // A downloader failure is not a VPN failure: take the badge from /status.
        const fresh = await request('/status').catch(() => null);
        if (current === generation) updateVpn(fresh?.vpn ?? null);
      } finally {
        polling = false;
        if (current === generation) schedule();
      }
    }
    function schedule() {
      pollTimer = setTimeout(poll, document.hidden || !frameVisible ? 15000 : 2000);
    }
    refreshVisible = poll;
    schedule();
  } catch {
    if (current !== generation) return;
    if (busy.isConnected) updateVpn(null);
    body.replaceChildren();
    failure(render);
  }
}

const encode = encodeURIComponent;
const localItem = (id) => '/items/' + encode(id);
const itemLink = (id) => '#item/' + encode(id);
let pollTimer;
let refreshVisible;
let frameVisible = true;
let player;
let isProtected = false;

function time(seconds) {
  const s = Math.max(0, Math.floor(seconds || 0));
  return Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
}

function humanSize(bytes) {
  if (bytes == null) return 'Unknown size';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (bytes >= 1000 && i < units.length - 1) {
    bytes /= 1000;
    i++;
  }
  return Number(bytes.toFixed(1)) + ' ' + units[i];
}

function select(label, choices) {
  const field = element('select');
  field.setAttribute('aria-label', label);
  for (const [value, title] of choices) field.add(new Option(title, value));
  return field;
}

function input(label, type = 'text') {
  const field = element('input');
  field.type = type;
  field.placeholder = label;
  field.setAttribute('aria-label', label);
  return field;
}

function linkTo(label, hash) {
  const link = element('a', label);
  link.href = hash;
  return link;
}

function rail(parent, title, items, horizontal = false) {
  parent.append(element('h3', title));
  const grid = element('div', null, horizontal ? 'shelf' : 'grid');
  parent.append(grid);
  for (const item of items) grid.append(poster(item));
  if (!items.length) grid.append(element('p', 'No titles here yet.'));
  return grid;
}

const artObserver = new IntersectionObserver(
  (entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      const img = entry.target;
      artObserver.unobserve(img);
      request(img.dataset.path, {binary: true})
        .then((blob) => {
          if (!img.isConnected) return;
          const url = URL.createObjectURL(blob);
          img.onload = () => {
            if (img.className === 'backdrop') {
              const palette = window.SailBackdrop?.paletteFromImage(img);
              if (palette) window.SailBackdrop.current?.setLights(palette);
            }
            URL.revokeObjectURL(url);
          };
          img.onerror = () => URL.revokeObjectURL(url);
          img.src = url;
        })
        .catch(() => img.remove());
    }
  },
  {rootMargin: '180px'},
);

function artwork(path, cls) {
  const img = element('img', null, cls);
  img.alt = '';
  if (path?.startsWith('/api/media/images/')) {
    img.dataset.path = path.slice('/api/media'.length);
    artObserver.observe(img);
  }
  return img;
}

function meter(fraction, label) {
  const bar = element('progress');
  bar.max = 1;
  bar.value = Math.max(0, Math.min(1, fraction || 0));
  bar.setAttribute('aria-label', label);
  return bar;
}

function poster(item) {
  const card = linkTo('', itemLink(item.id));
  card.className = 'poster';
  const frame = element('div', null, 'poster-frame');
  frame.append(artwork(item.poster, 'cover'));
  if (item.progress?.position_s && item.runtime_s) {
    frame.append(meter(item.progress.position_s / item.runtime_s, 'Watch progress'));
  }
  card.append(frame, element('strong', item.title), element('small', item.year || ''));
  return card;
}

function hero(item) {
  const banner = element('article', null, 'hero');
  const copy = element('div', null, 'hero-copy');
  const metadata = [
    item.year,
    item.runtime_s && Math.round(item.runtime_s / 60) + ' min',
    item.rating && '★ ' + item.rating,
    ...(item.genres || []),
  ].filter(Boolean);
  copy.append(element('small', metadata.join(' · ')), element('h2', item.title));
  if (item.overview) copy.append(element('p', item.overview));
  banner.append(artwork(item.backdrop || item.poster, 'backdrop'), copy);
  return banner;
}

async function home(body) {
  const [resume, recent, movies, shows] = await Promise.all([
    request('/continue'),
    request('/recent'),
    request('/library?kind=movie&sort=added'),
    request('/library?kind=series&sort=added'),
  ]);
  if (!body.isConnected) return;
  const signature = JSON.stringify([resume, recent, movies, shows]);
  if (body.dataset.signature === signature) return;
  body.dataset.signature = signature;
  body.replaceChildren();
  const featured = resume.items[0] || recent.items[0];
  if (featured) {
    const banner = hero(featured);
    banner.lastChild.append(linkTo('View title', itemLink(featured.id)));
    body.append(banner);
  }
  rail(body, 'Continue watching', resume.items, true);
  rail(body, 'Recently added', recent.items, true);
  rail(body, 'Movies', movies.items);
  rail(body, 'Shows', shows.items);
}

async function library(body, kind) {
  const search = input('Search your library', 'search');
  const order = select('Sort library', [
    ['added', 'Recently added'],
    ['title', 'Title'],
    ['year', 'Year'],
  ]);
  const form = element('form', null, 'actions');
  const results = element('div', null, 'grid');
  let cursor;
  let version = 0;
  const more = button('Load more', () => load(true));
  async function load(append = false) {
    const run = ++version;
    const params = new URLSearchParams({kind, q: search.value.trim(), sort: order.value});
    if (append && cursor) params.set('cursor', cursor);
    more.disabled = true;
    try {
      const page = await request('/library?' + params);
      if (version !== run) return;
      if (!append) results.replaceChildren();
      results.append(...page.items.map(poster));
      if (!results.children.length) results.append(element('p', 'No matching titles.'));
      cursor = page.next;
      more.hidden = !cursor;
    } finally {
      if (version === run) more.disabled = false;
    }
  }
  form.onsubmit = (event) => {
    event.preventDefault();
    load().catch(() => failure(load));
  };
  order.onchange = () => form.requestSubmit();
  const submit = element('button', 'Search');
  form.append(search, order, submit);
  body.replaceChildren(form, results, more);
  await load();
}

function tracks(label, values, initial) {
  const field = select(label, [['', initial], ...(values || []).map((t) => [t.index, t.label])]);
  return field;
}

async function detail(body, id) {
  const item = await request(localItem(id));
  if (!body.isConnected) return;
  const banner = hero(item);
  const heading = view.querySelector('#heading');
  heading.hidden = true;
  heading.textContent = item.title;
  const category = item.kind === 'movie' ? 'movies' : 'shows';
  for (const link of links) {
    if (link.hash === '#' + category) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  }
  body.replaceChildren(banner);
  const controls = element('div', null, 'actions');
  const audio = tracks('Audio track', item.audio, 'Default audio');
  const subs = tracks('Subtitle track', item.subtitles, 'Subtitles off');
  const start = (seconds) => play(item, seconds, audio.value, subs.value);
  if (item.kind !== 'series') {
    const position = item.progress?.position_s || 0;
    if (position) controls.append(button('Resume from ' + time(position), () => start(position)));
    controls.append(
      button(position ? 'Play from start' : 'Play', () => start(0)),
      audio,
      subs,
    );
  }
  controls.append(
    button(item.progress?.played ? 'Mark unwatched' : 'Mark watched', async () => {
      await request(localItem(id) + '/played', {
        method: 'POST',
        body: {played: !item.progress?.played},
      });
      await detail(body, id);
    }),
  );
  banner.lastChild.append(controls);
  if (item.seasons?.length) {
    const seasons = element('div', null, 'actions seasons');
    seasons.setAttribute('role', 'tablist');
    seasons.setAttribute('aria-label', 'Season');
    const episodes = element('section');
    episodes.id = 'episodes';
    episodes.setAttribute('role', 'tabpanel');
    const showSeason = (index) => {
      [...seasons.children].forEach((tab, i) => {
        tab.setAttribute('aria-selected', String(i === index));
        tab.tabIndex = i === index ? 0 : -1;
      });
      episodes.setAttribute('aria-labelledby', 'season-' + index);
      episodes.replaceChildren();
      for (const ep of item.seasons[index].episodes) {
        const row = linkTo('Episode ' + ep.episode + ' · ' + ep.title, itemLink(ep.id));
        row.className = 'episode';
        if (ep.progress?.position_s)
          row.append(meter(ep.progress.position_s / ep.runtime_s, 'Watch progress'));
        episodes.append(row);
      }
    };
    item.seasons.forEach((season, index) => {
      const tab = button(season.title, () => showSeason(index));
      tab.id = 'season-' + index;
      tab.setAttribute('role', 'tab');
      tab.setAttribute('aria-controls', episodes.id);
      tab.onkeydown = (event) => {
        const count = item.seasons.length;
        const target = {
          ArrowRight: (index + 1) % count,
          ArrowLeft: (index + count - 1) % count,
          Home: 0,
          End: count - 1,
        }[event.key];
        if (target === undefined) return;
        event.preventDefault();
        showSeason(target);
        seasons.children[target].focus();
      };
      seasons.append(tab);
    });
    body.append(seasons, episodes);
    showSeason(0);
  }
}

function protectedAction(label, action) {
  const control = button(label, action);
  control.dataset.guarded = 'true';
  guardControl(control);
  return control;
}

function guardControl(control) {
  control.disabled = !isProtected;
  control.title = isProtected ? '' : vpn.textContent;
  control.setAttribute(
    'aria-label',
    control.textContent + (isProtected ? '' : '. ' + vpn.textContent),
  );
}

function getTitles(body) {
  const form = element('form', null, 'actions');
  const query = input('Search for a movie or show', 'search');
  query.required = true;
  const kind = select('Download category', [
    ['movie', 'Movie'],
    ['tv', 'Show'],
  ]);
  const show = input('Show name');
  show.hidden = true;
  const results = element('div');
  const order = select('Sort results', [
    ['seeders', 'Most seeders'],
    ['size_bytes', 'Largest size'],
    ['uploaded', 'Newest upload'],
  ]);
  let rows = [];
  let searchRun = 0;
  const empty = () =>
    results.replaceChildren(element('p', 'Only download what you have the right to.'));
  function draw() {
    results.replaceChildren();
    if (!rows.length) results.append(element('p', 'No results. Try another title.'));
    const sorted = [...rows].sort((a, b) =>
      order.value === 'uploaded'
        ? String(b.uploaded || '').localeCompare(String(a.uploaded || ''))
        : b[order.value] - a[order.value],
    );
    for (const row of sorted) {
      const card = element('article', null, 'download');
      const add = protectedAction('Download', async () => {
        if (kind.value === 'tv' && !show.reportValidity()) return;
        add.disabled = true;
        try {
          await request('/downloads', {
            method: 'POST',
            body: {
              result_id: row.id,
              kind: kind.value,
              ...(show.hidden ? {} : {show: show.value.trim()}),
            },
          });
          location.hash = 'downloads';
        } finally {
          guardControl(add);
        }
      });
      card.append(
        element('h3', row.title),
        element(
          'p',
          [
            humanSize(row.size_bytes),
            row.seeders + ' seeders',
            row.leechers + ' leechers',
            row.uploaded,
          ]
            .filter(Boolean)
            .join(' · '),
        ),
        add,
      );
      results.append(card);
    }
  }
  async function search() {
    const run = ++searchRun;
    const response = await request(
      '/search?' + new URLSearchParams({q: query.value.trim(), kind: kind.value}),
    );
    if (run !== searchRun) return;
    rows = response.results;
    draw();
  }
  query.oninput = () => {
    if (!show.dataset.edited) show.value = query.value;
  };
  show.oninput = () => {
    show.dataset.edited = 'true';
  };
  kind.onchange = () => {
    show.hidden = kind.value !== 'tv';
    show.required = !show.hidden;
    rows = [];
    searchRun++;
    empty();
  };
  form.onsubmit = (event) => {
    event.preventDefault();
    search().catch(() => failure(search));
  };
  order.onchange = draw;
  form.append(query, kind, show, element('button', 'Search'), order);

  // A magnet the owner already has: same category and show name as search, same
  // VPN guard on the button.
  const paste = element('form', null, 'actions magnet');
  const magnet = input('Paste a magnet link');
  magnet.required = true;
  magnet.pattern = '\\s*[Mm][Aa][Gg][Nn][Ee][Tt]:\\?.+';
  magnet.title = 'A link that starts with magnet:?';
  magnet.autocomplete = 'off';
  magnet.spellcheck = false;
  const addMagnet = protectedAction('Add magnet', async () => {
    if (!magnet.reportValidity()) return;
    if (kind.value === 'tv' && !show.reportValidity()) return;
    addMagnet.disabled = true;
    try {
      await request('/downloads', {
        method: 'POST',
        body: {
          magnet: magnet.value.trim(),
          kind: kind.value,
          ...(show.hidden ? {} : {show: show.value.trim()}),
        },
      });
      magnet.value = '';
      location.hash = 'downloads';
    } catch (error) {
      if (error.message !== 'bad_request') throw error;
      notice.textContent = 'SAIL could not use that magnet link. Check it and try again.';
    } finally {
      guardControl(addMagnet);
    }
  });
  paste.onsubmit = (event) => {
    event.preventDefault();
    if (!addMagnet.disabled) addMagnet.click();
  };
  paste.append(magnet, addMagnet);

  empty();
  body.replaceChildren(form, paste, results);
}

function sheet(title) {
  const dialog = element('dialog');
  const heading = element('h2', title);
  dialog.setAttribute('aria-label', title);
  dialog.append(heading);
  const close = button('Close', () => dialog.close());
  dialog.append(close);
  document.body.append(dialog);
  dialog.onclose = () => dialog.remove();
  dialog.showModal();
  return dialog;
}

async function downloads(body) {
  const data = await request('/downloads');
  if (!body.isConnected) return;
  updateVpn(data.vpn, data.guard);
  const signature = JSON.stringify(data);
  if (body.dataset.signature === signature) return;
  body.dataset.signature = signature;
  const states = {
    queued: 'Queued',
    downloading: 'Downloading',
    stalled: 'Waiting for peers',
    paused: 'Paused',
    guard_paused: 'Waiting for VPN',
    seeding: 'Seeding',
    done: 'Complete',
    error: 'Download needs attention',
  };
  const cards = [];
  for (const download of data.downloads) {
    const card = element('article', null, 'download');
    const path = '/downloads/' + encode(download.id);
    const action = async (verb) => {
      await request(path + '/' + verb, {method: 'POST'});
      await downloads(body);
    };
    const actions = element('div', null, 'actions');
    if (download.state === 'paused' || download.state === 'guard_paused') {
      actions.append(protectedAction('Resume', () => action('resume')));
    } else if (['queued', 'downloading', 'stalled', 'seeding'].includes(download.state)) {
      actions.append(button('Pause', () => action('pause')));
    }
    if (download.library_item_id)
      actions.append(linkTo('Watch now', itemLink(download.library_item_id)));
    actions.append(
      button('Remove', () => {
        const dialog = sheet('Remove ' + download.name + '?');
        for (const mode of ['keep', 'delete']) {
          dialog.append(
            button(mode === 'keep' ? 'Keep files' : 'Delete files', async () => {
              await request(path + '?files=' + mode, {method: 'DELETE'});
              dialog.close();
              await downloads(body);
            }),
          );
        }
      }),
    );
    const percent = Math.round(download.progress * 100);
    const details = [
      download.kind === 'tv' ? 'Show' : 'Movie',
      states[download.state],
      download.state === 'seeding' && 'ratio ' + download.ratio.toFixed(1),
    ];
    card.append(
      element('small', details.filter(Boolean).join(' · ')),
      element('h3', download.name),
      meter(download.progress, percent + '% complete'),
      element(
        'p',
        [
          percent + '%',
          humanSize(download.down_bps) + '/s',
          download.eta_s != null && Math.ceil(download.eta_s / 60) + ' min left',
          download.peers + ' peers',
        ]
          .filter(Boolean)
          .join(' · '),
      ),
      actions,
    );
    cards.push(card);
  }
  const prior = document.activeElement;
  const focusIndex = [...body.querySelectorAll('button,a')].indexOf(prior);
  body.replaceChildren(...cards);
  if (focusIndex >= 0) body.querySelectorAll('button,a')[focusIndex]?.focus({preventScroll: true});
  if (!cards.length) body.append(element('p', 'No downloads yet.'), linkTo('Find a title', '#get'));
}

function connect(dialog) {
  const form = element('form', null, 'actions');
  const url = input('Jellyfin URL', 'url');
  url.value = 'http://127.0.0.1:18096';
  const key = input('Jellyfin API key', 'password');
  key.required = url.required = true;
  form.append(url, key, element('button', 'Connect'));
  const status = element('p');
  status.role = 'status';
  form.onsubmit = async (event) => {
    event.preventDefault();
    try {
      await request('/settings/jellyfin', {
        method: 'POST',
        body: {url: url.value, api_key: key.value},
      });
      key.value = '';
      dialog.close();
      render();
    } catch {
      status.textContent = 'Connection failed. Check the URL and API key, then try Connect again.';
    }
  };
  dialog.append(form, status);
}

function setupCards(status) {
  const host = document.querySelector('#setup');
  const steps = {
    jellyfin: [
      'Connect Jellyfin',
      'Finish the Jellyfin wizard, add library/movies and library/tv, then create a key in Dashboard → API Keys.',
    ],
    vpn: [
      'Set up Proton VPN',
      'Create a WireGuard config on a Proton P2P server with NAT-PMP enabled. Save the key to /srv/sail-data/media/secrets/protonvpn.key with mode 0600.',
    ],
    downloader: [
      'Start the downloader',
      'Give your account access to Docker, sign in again, then run scripts/media-stack.sh up on your SAIL host.',
    ],
    indexer: [
      'Start title search',
      'Run scripts/media-stack.sh up on your SAIL host to start the indexer.',
    ],
  };
  host.replaceChildren();
  for (const [key, [title, instructions]] of Object.entries(steps)) {
    if (status[key]?.state === 'not_configured') {
      const card = element('article', null, 'download');
      card.append(element('h3', title), element('p', instructions));
      card.append(
        key === 'jellyfin'
          ? button('Connect Jellyfin', () => connect(sheet(title)))
          : button('Check again', render),
      );
      host.append(card);
    } else if (['error', 'unreachable'].includes(status[key]?.state)) {
      host.append(
        element('p', 'SAIL could not reach the ' + key + ' service.'),
        button('Retry', render),
      );
    }
  }
}

async function settings() {
  const saved = await request('/settings');
  const dialog = sheet('Media settings');
  const form = element('form');
  const fields = {};
  for (const [key, name] of Object.entries({
    seed_ratio_limit: 'Seeding ratio limit',
    seed_time_limit_h: 'Seeding time limit (hours)',
    max_active: 'Maximum active downloads',
  })) {
    const label = element('label', name);
    const field = input(name, 'number');
    field.min = key === 'max_active' ? '1' : '0';
    field.step = key === 'seed_ratio_limit' ? '0.1' : '1';
    field.required = true;
    field.value = saved[key];
    label.append(field);
    fields[key] = field;
    form.append(label);
  }
  const message = element('p');
  form.onsubmit = async (event) => {
    event.preventDefault();
    const values = Object.fromEntries(Object.entries(fields).map(([k, v]) => [k, v.valueAsNumber]));
    try {
      await request('/settings', {
        method: 'PUT',
        body: {jellyfin_url: saved.jellyfin_url, ...values},
      });
      dialog.close();
    } catch {
      message.textContent = 'Settings could not be saved. Try Save again.';
    }
  };
  form.append(element('button', 'Save'), message);
  dialog.append(form);
}

function capabilities(video) {
  const supports = (mime) => video.canPlayType(mime) || window.MediaSource?.isTypeSupported(mime);
  const codecs = {
    video: {
      h264: 'video/mp4; codecs="avc1.42E01E"',
      vp9: 'video/webm; codecs="vp9"',
      av1: 'video/mp4; codecs="av01.0.05M.08"',
    },
    audio: {
      aac: 'audio/mp4; codecs="mp4a.40.2"',
      mp3: 'audio/mpeg',
      opus: 'audio/webm; codecs="opus"',
      flac: 'audio/flac',
    },
    containers: {mp4: 'video/mp4', webm: 'video/webm'},
  };
  return Object.fromEntries(
    Object.entries(codecs).map(([kind, types]) => [
      kind,
      Object.keys(types).filter((key) => supports(types[key])),
    ]),
  );
}

let hlsLoad;
function loadHls() {
  if (!hlsLoad)
    hlsLoad = new Promise((resolve, reject) => {
      const script = document.createElement('script');
      script.src = '/vendor/hls/hls.js';
      script.onload = () => resolve(window.Hls);
      script.onerror = () => {
        hlsLoad = null;
        reject(new Error('Player unavailable'));
      };
      document.head.append(script);
    });
  return hlsLoad;
}

let playAttempt = 0;
async function play(item, start, audio, subtitle) {
  const attempt = ++playAttempt;
  const route = generation;
  await player?.close();
  const video = element('video');
  video.playsInline = true;
  const response = await request(localItem(item.id) + '/play', {
    method: 'POST',
    body: {
      client: 'web',
      caps: capabilities(video),
      start_s: Math.floor(start),
      ...(audio !== '' && {audio_index: Number(audio)}),
      ...(subtitle !== '' && {subtitle_index: Number(subtitle)}),
    },
  });
  const path = '/sessions/' + encode(response.session);
  if (attempt !== playAttempt || route !== generation) {
    await request(path + '/stop', {method: 'POST', body: {position_s: response.start_s}});
    return;
  }
  const dialog = element('dialog', null, 'player');
  const controls = element('div', null, 'controls');
  const status = element('p');
  status.role = 'status';
  const position = () => Math.floor(video.readyState ? video.currentTime : response.start_s);
  let stopped = false;
  let reporting = Promise.resolve();
  function report(verb, keepalive = false) {
    const body = {position_s: position()};
    if (verb === 'progress') body.paused = video.paused;
    const send = () => request(path + '/' + verb, {method: 'POST', body, keepalive});
    reporting = (keepalive ? send() : reporting.then(send, send)).catch(() => {
      status.replaceChildren('SAIL could not save your position. ', button('Retry', send));
    });
    return reporting;
  }
  const progress = () => {
    if (!stopped && video.readyState) report('progress');
  };
  let idleTimer;
  let hls;
  const timer = setInterval(progress, 10000);
  const previousFocus = document.activeElement;
  async function close(unloading = false) {
    if (stopped) return;
    stopped = true;
    clearInterval(timer);
    clearTimeout(idleTimer);
    const saved = report('stop', unloading);
    video.pause();
    hls?.destroy();
    video.removeAttribute('src');
    video.load();
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    if ('mediaSession' in navigator) {
      for (const action of ['play', 'pause', 'seekbackward', 'seekforward']) {
        navigator.mediaSession.setActionHandler(action, null);
      }
      navigator.mediaSession.metadata = null;
    }
    dialog.close();
    dialog.remove();
    player = null;
    previousFocus?.focus();
    await saved;
  }
  player = {close};
  function reveal() {
    dialog.classList.remove('idle');
    clearTimeout(idleTimer);
    if (!video.paused)
      idleTimer = setTimeout(() => {
        if (!dialog.matches(':has(:focus-visible)')) dialog.classList.add('idle');
      }, 3000);
  }
  const toggle = () => (video.paused ? video.play() : video.pause());
  const skip = (n) => {
    video.currentTime = Math.max(
      0,
      Math.min(video.duration || response.duration_s, video.currentTime + n),
    );
  };
  const full = () =>
    document.fullscreenElement
      ? document.exitFullscreen()
      : document.documentElement.requestFullscreen();
  const toggleButton = button('Play', toggle);
  const scrub = input('Playback position', 'range');
  scrub.min = '0';
  scrub.max = response.duration_s;
  scrub.step = '1';
  scrub.value = response.start_s;
  scrub.oninput = () => {
    scrub.title = time(scrub.value);
  };
  scrub.onpointermove = (event) => {
    const rect = scrub.getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width));
    scrub.title = time(fraction * Number(scrub.max));
  };
  scrub.onchange = () => {
    video.currentTime = Number(scrub.value);
  };
  const clock = element('span', time(start));
  const volume = input('Volume', 'range');
  volume.min = 0;
  volume.max = 1;
  volume.step = 0.05;
  volume.value = video.volume;
  volume.oninput = () => {
    video.volume = Number(volume.value);
  };
  const languages = tracks('Audio track', item.audio, 'Default audio');
  languages.value = audio;
  const captions = tracks('Subtitle track', response.subtitles, 'Subtitles off');
  captions.value = subtitle;
  languages.onchange = () =>
    play(item, position(), languages.value, captions.value).catch(() => failure(render));
  for (const track of response.subtitles || []) {
    const node = element('track');
    node.kind = 'subtitles';
    node.label = track.label;
    node.srclang = track.lang || 'und';
    node.src = track.url;
    video.append(node);
  }
  const applyCaptions = () => {
    (response.subtitles || []).forEach((track, i) => {
      video.textTracks[i].mode = String(track.index) === captions.value ? 'showing' : 'disabled';
    });
  };
  captions.onchange = applyCaptions;
  let next;
  const nextCard = button('Next episode', async () => {
    const episode = await request(localItem(next.id));
    await play(episode, episode.progress?.position_s || 0, '', '');
  });
  nextCard.hidden = true;
  if (item.series_id)
    request(localItem(item.series_id))
      .then((series) => {
        const episodes = series.seasons.flatMap((s) => s.episodes);
        const index = episodes.findIndex((ep) => ep.id === item.id);
        if (index >= 0) next = episodes[index + 1];
      })
      .catch(() => {});
  video.ontimeupdate = () => {
    scrub.value = video.currentTime;
    clock.textContent =
      time(video.currentTime) + ' / ' + time(video.duration || response.duration_s);
    nextCard.hidden = !next || video.duration - video.currentTime > 30;
  };
  video.onloadedmetadata = () => {
    video.currentTime = response.start_s;
    scrub.max = video.duration || response.duration_s;
    applyCaptions();
    video.play().catch(reveal);
  };
  video.onpause = () => {
    toggleButton.textContent = 'Play';
    reveal();
    progress();
  };
  video.onplay = () => {
    toggleButton.textContent = 'Pause';
    reveal();
  };
  video.onseeked = progress;
  video.onerror = () => {
    if (!stopped)
      status.replaceChildren(
        'This video could not be played. ',
        button('Retry', () => play(item, position(), languages.value, captions.value)),
      );
  };
  dialog.oncancel = (event) => {
    event.preventDefault();
    close();
  };
  dialog.onpointermove = dialog.onfocusin = dialog.onpointerdown = reveal;
  const keys = {
    ' ': toggle,
    k: toggle,
    j: () => skip(-10),
    l: () => skip(10),
    arrowleft: () => skip(-10),
    arrowright: () => skip(10),
    f: full,
    m: () => {
      video.muted = !video.muted;
    },
    c: () => {
      captions.selectedIndex = captions.selectedIndex ? 0 : Math.min(1, captions.length - 1);
      applyCaptions();
    },
  };
  dialog.onkeydown = (event) => {
    if (
      event.target.matches('input,select') ||
      (event.key === ' ' && event.target.matches('button'))
    )
      return;
    const action = keys[event.key.toLowerCase()];
    if (action) {
      event.preventDefault();
      reveal();
      Promise.resolve(action()).catch(reveal);
    }
  };
  controls.append(
    element('strong', item.title),
    clock,
    scrub,
    toggleButton,
    button('−10 s', () => skip(-10)),
    button('+10 s', () => skip(10)),
    languages,
    captions,
    volume,
    button('Fullscreen', full),
    button('Close player', close),
    nextCard,
    status,
  );
  const backdrop = view.querySelector('.backdrop');
  if (backdrop?.naturalWidth && document.documentElement.classList.contains('sail-backdrop-on')) {
    const palette = window.SailBackdrop?.paletteFromImage(backdrop);
    if (palette) dialog.style.setProperty('--player-light', palette[0]);
  }
  dialog.append(video, controls);
  document.body.append(dialog);
  dialog.showModal();
  video.tabIndex = -1;
  video.focus();
  if ('mediaSession' in navigator) {
    navigator.mediaSession.metadata = new MediaMetadata({title: item.title});
    navigator.mediaSession.setActionHandler('play', () => video.play().catch(reveal));
    navigator.mediaSession.setActionHandler('pause', () => video.pause());
    navigator.mediaSession.setActionHandler('seekbackward', () => skip(-10));
    navigator.mediaSession.setActionHandler('seekforward', () => skip(10));
  }
  try {
    if (response.mode === 'hls' && !video.canPlayType('application/vnd.apple.mpegurl')) {
      const Hls = await loadHls();
      if (stopped) return;
      hls = new Hls();
      hls.on(Hls.Events.ERROR, (_, data) => {
        if (data.fatal) video.onerror();
      });
      hls.loadSource(response.url);
      hls.attachMedia(video);
    } else {
      video.src = response.url;
    }
  } catch {
    video.onerror();
  }
}

// Beacon cannot carry the required Authorization header. The stop uses fetch keepalive.
window.addEventListener('pagehide', () => player?.close(true));
window.addEventListener('hashchange', render);
document.addEventListener('visibilitychange', () => refreshVisible?.());
new IntersectionObserver(([entry]) => {
  if (frameVisible !== entry.isIntersecting) {
    frameVisible = entry.isIntersecting;
    refreshVisible?.();
  }
}).observe(document.documentElement);
document
  .querySelector('header')
  .insertBefore(button('Settings', settings), document.querySelector('nav'));
render();
