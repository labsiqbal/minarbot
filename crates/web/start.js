// How long a download may stay silent. A slow link keeps sending and is
// waited for; a stalled one is given up on.
const STALL_MS = 20000;

// Downloads `url` for the app and its screens, as long as data keeps
// arriving. `progress` hears the bytes received so far. A file the server no
// longer has belongs to an older build: the app hears `minarbot:client-gone`
// and loads the new one.
globalThis.minarbotDownload = async (url, { cache = 'default', progress } = {}) => {
  const controller = new AbortController();
  let timer;
  const wait = () => {
    clearTimeout(timer);
    timer = setTimeout(() => controller.abort(), STALL_MS);
  };
  wait();
  let response;
  try {
    response = await fetch(url, { cache, signal: controller.signal });
  } catch (error) {
    clearTimeout(timer);
    throw error;
  }
  if (response.status === 404) window.dispatchEvent(new Event('minarbot:client-gone'));
  if (!response.ok || !response.body) {
    clearTimeout(timer);
    return response;
  }
  const reader = response.body.getReader();
  let received = 0;
  const body = new ReadableStream({
    async pull(stream) {
      wait();
      let part;
      try {
        part = await reader.read();
      } catch (error) {
        clearTimeout(timer);
        throw error;
      }
      if (part.done) {
        clearTimeout(timer);
        stream.close();
        return;
      }
      received += part.value.byteLength;
      progress?.(received);
      stream.enqueue(part.value);
    },
    cancel(reason) {
      clearTimeout(timer);
      return reader.cancel(reason);
    },
  });
  return new Response(body, { status: response.status, statusText: response.statusText, headers: response.headers });
};

const status = document.getElementById('appearance-startup');
const fallback = document.getElementById('appearance-fallback');
const title = fallback.querySelector('h1')?.textContent ?? 'Conversation';
let glue;
let stopped = false;

// Shows `message` with a Reload button in place of the app. This runs in plain
// JavaScript: after a failure the Wasm module cannot be trusted to draw. Loading
// help stays only when the app did not load.
function fail(message, loaded) {
  stopped = true;
  if (loaded) fallback.querySelector('.app-boot__help')?.remove();
  if (status) status.textContent = message;
  fallback.classList.add('is-stuck');
  if (!fallback.querySelector('.app-boot__reload')) {
    const reload = document.createElement('button');
    reload.type = 'button';
    reload.className = 'k-btn k-btn--md k-btn--primary app-boot__reload';
    reload.textContent = 'Reload';
    reload.addEventListener('click', () => location.reload());
    status?.after(reload);
  }
  document.getElementById('leptos-root')?.setAttribute('hidden', '');
  fallback.hidden = false;
  fallback.querySelector('.app-boot__reload')?.focus();
}

// The client's panic hook logs the panic and sends this event; a Wasm trap
// without a panic reaches the page as an uncaught `WebAssembly.RuntimeError`.
const stop = () => { if (!stopped) fail('Minarbot stopped because of an error.', true); };
window.addEventListener('minarbot:failed', stop);
window.addEventListener('error', event => {
  if (event.error instanceof WebAssembly.RuntimeError) stop();
});
window.addEventListener('unhandledrejection', event => {
  if (event.reason instanceof WebAssembly.RuntimeError) stop();
});

const loading = status?.textContent ?? '';
const progress = received => {
  if (status && !stopped) status.textContent = `${loading} ${(received / 1e6).toFixed(1)} MB`;
};
for (const cache of ['default', 'reload']) {
  try {
    const module = await import('./__APP__.js');
    const response = await globalThis.minarbotDownload('__WASM_URL__', { cache, progress });
    if (!response.ok) throw new Error('Minarbot download failed');
    await module.default({ module_or_path: response });
    glue = module;
    break;
  } catch {
    if (status) status.textContent = `Retrying ${title}…`;
    fallback.classList.add('is-stuck');
  }
}

if (glue) {
  try {
    const pairing = document.querySelector('#leptos-root[data-pairing]');
    const editing = pairing && (fallback.contains(document.activeElement)
      || Array.from(fallback.querySelectorAll('input')).some(input => input.value));
    if (!editing) {
      glue.__MOUNT__();
      if (!stopped) fallback.hidden = true;
      // Cached documents can still contain data from a revoked browser session.
      window.addEventListener('pagehide', event => {
        if (event.persisted) document.getElementById('leptos-root').hidden = true;
      });
      window.addEventListener('pageshow', event => {
        if (event.persisted) location.reload();
      });
    }
  } catch {
    document.getElementById('leptos-root').replaceChildren();
    glue = undefined;
  }
}
if (!glue && !stopped) fail(`${title} could not load. Reload this page to retry.`);
