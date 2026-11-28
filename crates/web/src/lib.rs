//! Browser entry point. `wasm-bindgen`'s `start` hook runs when the JS glue
//! calls `init()`.
//!
//! The web platform starts with an empty font database and initialises graphics
//! asynchronously: `run_embedded` returns a handle immediately, and the launch
//! closure runs only after WebGPU/WebGL2 is ready. The handle must be kept alive
//! for the lifetime of the page, hence the thread-local.

mod client;
mod lobby;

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
        // The web text system has no fonts until we install them. Do it before
        // the first window so the first frame can measure text.
        if let Err(error) = cx.text_system().add_fonts(vec![
            Cow::Borrowed(FONT_REGULAR),
            Cow::Borrowed(FONT_BOLD),
        ]) {
            log::error!("failed to install bundled fonts: {error}");
        }

        let (player_id, name) = client::identity();
        let state = camelup_core::State::new(client::ROOM);
        let board = cx.new(|_cx| {
            camelup_ui::Board::with_command_sink(state, client::command_sink())
        });
        board.update(cx, |board, cx| {
            board.set_player(player_id.clone(), name.clone(), cx)
        });

        let weak_board = board.downgrade();
        let client = client::Client::new(cx.to_async(), weak_board, player_id, name);

        cx.open_window(WindowOptions::default(), |_window, _cx| board)
            .expect("failed to open the board window");

        client::install(client);
    });

    APP_HANDLE.with(|slot| *slot.borrow_mut() = Some(handle));
    Ok(())
}
