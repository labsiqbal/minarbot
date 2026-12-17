use leptos::{
    __reexports::send_wrapper::SendWrapper, prelude::*, reactive::computed::ScopedFuture,
    tachys::reactive_graph::OwnedView,
};
use std::{future::Future, pin::Pin, rc::Rc};

pub(crate) type ChunkView = Result<AnyView, leptos::wasm_split::SplitLoaderError>;

type Render = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<AnyView>>>>>;

/// Renders a lazy view, with a status while it loads and Retry when it fails.
pub(crate) fn load<F, E>(
    label: &'static str,
    render: impl Fn() -> F + Send + Clone + 'static,
) -> impl IntoView
where
    F: Future<Output = Result<AnyView, E>> + 'static,
{
    // Every lazy view shares one copy of the Suspense below.
    let render: Render = Rc::new(move || {
        let view = render();
        Box::pin(async move { view.await.ok() })
    });
    suspense(label, SendWrapper::new(render))
}

/// Creates a child owner whose entire reactive subtree is paused before its
/// signals are disposed when the enclosing owner cleans up.
///
/// `Owner::cleanup` cleans children in creation order, so a sibling `guard`
/// created before `content` runs `content.pause()` while `content`'s children
/// list is still intact. Any nested `RenderEffect` already queued in the
/// microtask queue then sees `owner.paused() == true` instead of running
/// against disposed signals before `Suspense` drops it asynchronously.
fn guarded_owner() -> Owner {
    let guard = Owner::new();
    let content = Owner::new();
    let pause = content.clone();
    guard.with(|| on_cleanup(move || pause.pause()));
    // Keep `guard` alive until the parent owner drops its arena nodes, which
    // happens after it finishes running child cleanups.
    let _keep_guard = StoredValue::new_local(guard);
    content
}

fn suspense(label: &'static str, render: SendWrapper<Render>) -> AnyView {
    let content = guarded_owner();
    let view = content.with(|| {
        let attempt = RwSignal::new(0_u32);
        view! {
            <Suspense fallback=move || view! {
                <span class="sr-only" role="status">{format!("Loading {label}…")}</span>
            }>
                {move || {
                    attempt.track();
                    let view = render();
                    Suspend::new(SendWrapper::new(async move {
                        // Reads while the view builds must not rebuild it later.
                        match ScopedFuture::new_untracked(view).await {
                            Some(view) => view,
                            None => {
                                // After an update its code is gone with the build
                                // this document came from: load the new build.
                                let updated = crate::session::updated();
                                if updated {
                                    crate::session::reload_for_update();
                                }
                                view! {
                                    <div class="conversation-startup">
                                        <p class="message-error" role="alert">{if updated { "Minarbot was updated.".to_owned() } else { format!("Could not load {label}.") }}</p>
                                        <button type="button" class="k-btn k-btn--sm" on:click=move |_| if updated {
                                            crate::session::reload();
                                        } else {
                                            attempt.update(|value| *value += 1);
                                        }>{if updated { "Reload" } else { "Retry" }}</button>
                                    </div>
                                }.into_any()
                            }
                        }
                    }))
                }}
            </Suspense>
        }
    });
    OwnedView::new_with_owner(view, content).into_any()
}

#[cfg(test)]
mod tests {
    use super::guarded_owner;
    use leptos::prelude::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[test]
    fn guarded_owner_pauses_descendants_before_disposing_signals() -> Result<(), String> {
        let parent = Owner::new();
        let paused_before_signal_disposal = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&paused_before_signal_disposal);

        let (content, nested, signal) = parent.with(|| {
            let content = guarded_owner();
            let (nested, signal) = content.with(|| {
                let signal = RwSignal::new(42_u32);
                let nested = Owner::new();
                let nested_check = nested.clone();
                on_cleanup(move || {
                    if nested_check.paused() && signal.try_get_untracked() == Some(42) {
                        flag.store(true, Ordering::SeqCst);
                    }
                });
                (nested, signal)
            });
            (content, nested, signal)
        });

        if content.paused() || nested.paused() {
            return Err("owners should start unpaused".into());
        }
        parent.cleanup();
        if !content.paused() || !nested.paused() {
            return Err("cleanup did not pause content and its nested owner".into());
        }
        if !paused_before_signal_disposal.load(Ordering::SeqCst) {
            return Err("nested owner was not paused before content cleanup ran".into());
        }
        if signal.try_get_untracked().is_some() {
            return Err("content signal was not disposed by cleanup".into());
        }
        Ok(())
    }
}
