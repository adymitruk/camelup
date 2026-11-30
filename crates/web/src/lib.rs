//! Pure-Rust WASM entry point: boots GPUI on WebGPU/WebGL2, mounts `Board`,
//! and connects the multiplayer + admin + replay + solo + audio + QR client.

mod audio;
mod client;
mod overlays;
mod qr;
mod solo;

use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::Arc;

use gpui::{AppContext as _, Application, ApplicationHandle, WindowOptions};
use gpui_web::{CanvasFontFallback, WebBackendPreference, WebPlatform};
use wasm_bindgen::prelude::*;

static FONT_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSans.ttf");
static FONT_BOLD: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSans-Bold.ttf");

thread_local! {
    static APP_HANDLE: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    console_error_panic_hook::set_once();
    gpui_web::init_logging();

    let platform = WebPlatform::new_with_backend_and_font_fallback(
        false,
        WebBackendPreference::Auto,
        CanvasFontFallback::EmojiAndCjk,
    );
    let http_client = platform.fetch_http_client();

    let app = Application::with_platform(std::rc::Rc::new(platform))
        .with_http_client(Arc::new(http_client));

    let handle = app.run_embedded(|cx| {
        if let Err(error) = cx.text_system().add_fonts(vec![
            Cow::Borrowed(FONT_REGULAR),
            Cow::Borrowed(FONT_BOLD),
        ]) {
            log::error!("failed to install bundled fonts: {error}");
        }

        let board = cx.new(|_cx| {
            camelup_ui::Board::new(camelup_ui::demo_state(), client::intent_sink())
        });
        let weak_board = board.downgrade();
        let client = client::Client::new(cx.to_async(), weak_board);

        cx.open_window(WindowOptions::default(), |_window, _cx| board)
            .expect("failed to open the Camel Up GPUI window");

        client::install(client);
    });

    APP_HANDLE.with(|slot| *slot.borrow_mut() = Some(handle));
    Ok(())
}
