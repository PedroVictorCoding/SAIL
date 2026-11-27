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
  control.onclick = () => Promise.resolve().then(action).catch(() => failure(action));
  return control;
}

function failure(retry) {
  notice.replaceChildren('SAIL could not finish that request. ', button('Retry', retry));
}

async function request(path, options = {}) {
  if (!token) {
    const response = await fetch('/api/guardian/token', {cache: 'no-store'});
    if (!response.ok) throw new Error('Authorization unavailable');
    token = (await response.json()).token;
  }
  const {method = 'GET', body, binary, keepalive = false} = options;
  const headers = {Authorization: `Bearer ${token}`};
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const response = await fetch('/api/media' + path, {
    method, headers, body: JSON.stringify(body), keepalive, cache: 'no-store',
  });
  if (response.status === 401) token = null;
  if (!response.ok) throw new Error((await response.json().catch(() => ({}))).error);
  if (response.status === 204) return null;
  return binary ? response.blob() : response.json();
}

function updateVpn(value) {
  vpn.dataset.state = value?.state || 'unknown';
  const labels = {
    connected: ['Protected', value?.country].filter(Boolean).join(' · '),
    down: 'VPN down — downloads paused',
    connecting: 'VPN connecting — downloads paused',
    not_configured: 'VPN not set up',
    unknown: 'VPN status unavailable',
  };
  vpn.textContent = labels[vpn.dataset.state] || labels.unknown;
}

async function render() {
  const current = ++generation;
  const link = links.find(item => item.hash === location.hash) || links[0];
  for (const entry of links) {
    if (entry === link) entry.setAttribute('aria-current', 'page');
    else entry.removeAttribute('aria-current');
  }
  const heading = element('h2', link.textContent);
  heading.id = 'heading';
  view.replaceChildren(heading);
  notice.replaceChildren();
  try {
    const status = await request('/status');
    if (current !== generation) return;
    updateVpn(status.vpn);
  } catch {
    if (current !== generation) return;
    updateVpn(null);
    failure(render);
  }
}

window.addEventListener('hashchange', render);
render();
