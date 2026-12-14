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

for (const cache of ['default', 'reload']) {
  try {
    const module = await import('./__APP__.js');
    const response = await fetch('__WASM_URL__', { cache, signal: AbortSignal.timeout(4000) });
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
