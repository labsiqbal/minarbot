use leptos::prelude::*;

pub fn page(error: String) -> impl IntoView {
    view! {
        <main>
            <div class="pairing-brand">
                <svg class="brand-crest" width="36" height="36" viewBox="0 0 64 64" aria-hidden="true">
                    <defs>
                        <linearGradient id="vulpine-crown-pairing" x1="0" y1="0" x2="0" y2="1">
                            <stop offset="0%" stop-color="#F58D5C" />
                            <stop offset="48%" stop-color="#F27438" />
                            <stop offset="100%" stop-color="#D85A21" />
                        </linearGradient>
                    </defs>
                    <rect x="1.5" y="1.5" width="61" height="61" rx="15" fill="#161311" stroke="#3B2B23" stroke-width="1.5" />
                    <path d="M13.7 35C19 33.6 24.9 35.3 28.2 39.2L32 50.7L35.8 39.2C39.1 35.3 45 33.6 50.3 35C46.7 42.6 39.7 48.2 32 50.7C24.3 48.2 17.3 42.6 13.7 35Z" fill="#FFF3EA" />
                    <path d="M32 23C28 23 22.9 17.1 16.5 12.6C14.2 20.5 13.4 27.7 13.9 33.1C19.6 30.6 25.6 31.6 29.1 36L32 46.7L34.9 36C38.4 31.6 44.4 30.6 50.1 33.1C50.6 27.7 49.8 20.5 47.5 12.6C41.1 17.1 36 23 32 23Z" fill="url(#vulpine-crown-pairing)" />
                    <path d="M18.4 17.8C17.6 22.2 17.4 26 17.9 29C20.4 28 22.9 27.9 25.3 28.5C23.2 24.3 20.7 20.5 18.4 17.8ZM45.6 17.8C46.4 22.2 46.6 26 46.1 29C43.6 28 41.1 27.9 38.7 28.5C40.8 24.3 43.3 20.5 45.6 17.8ZM29.8 47.4L32 50.8L34.2 47.4L32 46.2Z" fill="#161311" />
                    <path class="mascot-anim--blink" d="M19.6 33.3C22.4 32.9 25.6 34.1 27.5 36.5C24.6 36.6 21.8 35.5 19.6 33.3ZM44.4 33.3C41.6 32.9 38.4 34.1 36.5 36.5C39.4 36.6 42.2 35.5 44.4 33.3Z" fill="#FFF3EA" />
                </svg>
                <h1>"Pair this device"</h1>
            </div>
            <p>"Get a code from Settings > Devices on a browser that can open Minarbot."</p>
            {(!error.is_empty()).then(|| view! { <p role="alert">{error}</p> })}
            <form method="post" action="/pair">
                <label for="pair-code">"Pairing code"</label>
                <input id="pair-code" name="code" inputmode="numeric" autocomplete="one-time-code"
                    pattern="[0-9]{6}" maxlength="6" required />
                <label for="pair-name">"Device name"</label>
                <input id="pair-name" name="name" maxlength="64" required />
                <button type="submit">"Pair device"</button>
            </form>
        </main>
    }
}
