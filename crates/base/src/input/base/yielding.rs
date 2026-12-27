//! Hands control back to the browser between batches of long-running work.

#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
let layoutChannel;
const layoutContinuations = [];
export function yieldForLayout() {
    if (!layoutChannel) {
        layoutChannel = new MessageChannel();
        layoutChannel.port1.onmessage = () => layoutContinuations.shift()?.();
    }
    return new Promise(resolve => {
        layoutContinuations.push(resolve);
        layoutChannel.port2.postMessage(null);
    });
}
"#)]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = yieldForLayout)]
    fn yield_for_layout() -> js_sys::Promise;
}

/// A macrotask boundary, so that input and painting run between layout batches.
pub(super) async fn yield_layout() {
    let _ = wasm_bindgen_futures::JsFuture::from(yield_for_layout()).await;
}
