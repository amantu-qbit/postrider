//! Lets go of WebKit when the window is closed.
//!
//! Tauri keeps the context of a webview for the next one. With it stays the process that WebKit
//! uses for the network, which is never needed here and takes more memory than our own.

use tauri::EventLoopMessage;
use tauri_runtime_wry::tao::event::Event;
use tauri_runtime_wry::tao::event_loop::{ControlFlow, EventLoopProxy, EventLoopWindowTarget};
use tauri_runtime_wry::{
    Context, EventLoopIterationContext, Message, Plugin, PluginBuilder, WebContextStore,
};

pub struct ForgetContexts;

impl PluginBuilder<EventLoopMessage> for ForgetContexts {
    type Plugin = Self;
    fn build(self, _: Context<EventLoopMessage>) -> Self {
        self
    }
}

impl Plugin<EventLoopMessage> for ForgetContexts {
    fn on_event(
        &mut self,
        _: &Event<Message<EventLoopMessage>>,
        _: &EventLoopWindowTarget<Message<EventLoopMessage>>,
        _: &EventLoopProxy<Message<EventLoopMessage>>,
        _: &mut ControlFlow,
        _: EventLoopIterationContext<'_, EventLoopMessage>,
        contexts: &WebContextStore,
    ) -> bool {
        if let Ok(mut contexts) = contexts.lock() {
            contexts.retain(|_, c| !c.referenced_by_webviews.is_empty());
        }
        false
    }
}
