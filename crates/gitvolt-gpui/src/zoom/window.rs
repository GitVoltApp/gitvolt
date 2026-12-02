//! A zoomed window: `gpui`'s `PlatformWindow` and the raw handles, delegated method by method with sizes and input scaled.

use gpui::*;
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle};
use std::rc::Rc;
use std::sync::Arc;
use anyhow::Result;
use futures::channel::oneshot;
use super::{frame_drawn, trace, factor, scaled_down, scaled_up, down, up, input_down, ZoomWindow};

impl HasWindowHandle for ZoomWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let w = self.inner.0.borrow();
        let raw = w.window_handle()?.as_raw();
        // SAFETY: the handle names the OS window, which lives as long as `self.inner`'s box.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for ZoomWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let w = self.inner.0.borrow();
        let raw = w.display_handle()?.as_raw();
        // SAFETY: as above, the display outlives the window.
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

impl PlatformWindow for ZoomWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        let b = self.inner.0.borrow().bounds();
        Bounds::new(b.origin, scaled_down(b.size))
    }

    fn window_bounds(&self) -> WindowBounds {
        self.inner.0.borrow().window_bounds()
    }

    fn content_size(&self) -> Size<Pixels> {
        scaled_down(self.inner.0.borrow().content_size())
    }

    fn resize(&mut self, s: Size<Pixels>) {
        self.inner.0.borrow_mut().resize(scaled_up(s));
    }

    fn scale_factor(&self) -> f32 {
        self.inner.0.borrow().scale_factor() * factor()
    }

    fn mouse_position(&self) -> Point<Pixels> {
        down(self.inner.0.borrow().mouse_position())
    }

    fn on_input(&self, mut callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.inner.0.borrow().on_input(Box::new(move |e| {
            trace(&e);
            callback(input_down(e))
        }));
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        *self.resized.borrow_mut() = Some(callback);
        let resized = self.resized.clone();
        self.inner.0.borrow().on_resize(Box::new(move |s, scale| {
            if let Some(cb) = resized.borrow_mut().as_mut() {
                cb(scaled_down(s), scale * factor());
            }
        }));
    }

    fn show_window_menu(&self, position: Point<Pixels>) {
        self.inner.0.borrow().show_window_menu(up(position));
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        self.inner.0.borrow().update_ime_position(Bounds::new(up(bounds.origin), scaled_up(bounds.size)));
    }

    fn set_client_inset(&self, inset: Pixels) {
        self.inner.0.borrow().set_client_inset(inset * factor());
    }

    fn visual_viewport_bounds(&self) -> Bounds<Pixels> {
        let b = self.inner.0.borrow().visual_viewport_bounds();
        Bounds::new(down(b.origin), scaled_down(b.size))
    }

    fn draw(&self, scene: &Scene) {
        let before = std::time::Instant::now();
        self.inner.0.borrow().draw(scene);
        frame_drawn(before);
    }

    fn is_maximized(&self) -> bool {
        self.inner.0.borrow_mut().is_maximized()
    }
    fn on_visual_viewport_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_visual_viewport_changed(callback)
    }
    fn prepare_frame(&self) -> bool {
        self.inner.0.borrow_mut().prepare_frame()
    }
    fn appearance(&self) -> WindowAppearance {
        self.inner.0.borrow_mut().appearance()
    }
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.inner.0.borrow_mut().display()
    }
    fn modifiers(&self) -> Modifiers {
        self.inner.0.borrow_mut().modifiers()
    }
    fn capslock(&self) -> Capslock {
        self.inner.0.borrow_mut().capslock()
    }
    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.inner.0.borrow_mut().set_input_handler(input_handler)
    }
    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.inner.0.borrow_mut().take_input_handler()
    }
    fn set_text_input_configuration(&mut self, configuration: TextInputConfiguration) {
        self.inner.0.borrow_mut().set_text_input_configuration(configuration)
    }
    fn prompt(
        &self,
        level: PromptLevel,
        msg: &str,
        detail: Option<&str>,
        answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        self.inner.0.borrow_mut().prompt(level, msg, detail, answers)
    }
    fn activate(&self) {
        self.inner.0.borrow_mut().activate()
    }
    fn request_attention(&self) {
        self.inner.0.borrow_mut().request_attention()
    }
    fn is_active(&self) -> bool {
        self.inner.0.borrow_mut().is_active()
    }
    fn visibility(&self) -> WindowVisibility {
        self.inner.0.borrow_mut().visibility()
    }
    fn is_hovered(&self) -> bool {
        self.inner.0.borrow_mut().is_hovered()
    }
    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.inner.0.borrow_mut().background_appearance()
    }
    fn set_title(&mut self, title: &str) {
        self.inner.0.borrow_mut().set_title(title)
    }
    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance) {
        self.inner.0.borrow_mut().set_background_appearance(background_appearance)
    }
    fn minimize(&self) {
        self.inner.0.borrow_mut().minimize()
    }
    fn zoom(&self) {
        self.inner.0.borrow_mut().zoom()
    }
    fn toggle_fullscreen(&self) {
        self.inner.0.borrow_mut().toggle_fullscreen()
    }
    fn is_fullscreen(&self) -> bool {
        self.inner.0.borrow_mut().is_fullscreen()
    }
    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        self.inner.0.borrow_mut().frame_waker()
    }
    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.inner.0.borrow_mut().on_request_frame(callback)
    }
    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner.0.borrow_mut().on_active_status_change(callback)
    }
    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.inner.0.borrow_mut().on_visibility_change(callback)
    }
    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner.0.borrow_mut().on_hover_status_change(callback)
    }
    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_moved(callback)
    }
    fn on_display_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_display_changed(callback)
    }
    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.inner.0.borrow_mut().on_should_close(callback)
    }
    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
        self.inner.0.borrow_mut().on_hit_test_window_control(callback)
    }
    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.inner.0.borrow_mut().on_close(callback)
    }
    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_appearance_changed(callback)
    }
    fn on_button_layout_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_button_layout_changed(callback)
    }
    fn schedule_frame(&self) {
        self.inner.0.borrow_mut().schedule_frame()
    }
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.inner.0.borrow_mut().sprite_atlas()
    }
    fn is_subpixel_rendering_supported(&self) -> bool {
        self.inner.0.borrow_mut().is_subpixel_rendering_supported()
    }
    fn get_title(&self) -> String {
        self.inner.0.borrow_mut().get_title()
    }
    fn tabbed_windows(&self) -> Option<Vec<SystemWindowTab>> {
        self.inner.0.borrow_mut().tabbed_windows()
    }
    fn tab_bar_visible(&self) -> bool {
        self.inner.0.borrow_mut().tab_bar_visible()
    }
    fn set_edited(&mut self, edited: bool) {
        self.inner.0.borrow_mut().set_edited(edited)
    }
    fn set_document_path(&self, path: Option<&std::path::Path>) {
        self.inner.0.borrow_mut().set_document_path(path)
    }
    fn toggle_simple_fullscreen(&self) {
        self.inner.0.borrow_mut().toggle_simple_fullscreen()
    }
    fn is_simple_fullscreen(&self) -> bool {
        self.inner.0.borrow_mut().is_simple_fullscreen()
    }
    #[cfg(target_os = "macos")]
    fn set_traffic_light_position(&self, position: Point<Pixels>) {
        self.inner.0.borrow_mut().set_traffic_light_position(position)
    }
    fn show_character_palette(&self) {
        self.inner.0.borrow_mut().show_character_palette()
    }
    fn titlebar_double_click(&self, is_resizable: bool, is_minimizable: bool) {
        self.inner.0.borrow_mut().titlebar_double_click(is_resizable, is_minimizable)
    }
    fn on_move_tab_to_new_window(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_move_tab_to_new_window(callback)
    }
    fn on_merge_all_windows(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_merge_all_windows(callback)
    }
    fn on_select_previous_tab(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_select_previous_tab(callback)
    }
    fn on_select_next_tab(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_select_next_tab(callback)
    }
    fn on_toggle_tab_bar(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().on_toggle_tab_bar(callback)
    }
    fn merge_all_windows(&self) {
        self.inner.0.borrow_mut().merge_all_windows()
    }
    fn move_tab_to_new_window(&self) {
        self.inner.0.borrow_mut().move_tab_to_new_window()
    }
    fn toggle_window_tab_overview(&self) {
        self.inner.0.borrow_mut().toggle_window_tab_overview()
    }
    fn set_tabbing_identifier(&self, identifier: Option<String>) {
        self.inner.0.borrow_mut().set_tabbing_identifier(identifier)
    }
    fn native_window_state(&self) -> Option<Vec<u8>> {
        self.inner.0.borrow_mut().native_window_state()
    }
    fn restore_native_window_state(&self, state: &[u8]) {
        self.inner.0.borrow_mut().restore_native_window_state(state)
    }
    #[cfg(target_os = "windows")]
    fn get_raw_handle(&self) -> windows::Win32::Foundation::HWND {
        self.inner.0.borrow_mut().get_raw_handle()
    }
    fn inner_window_bounds(&self) -> WindowBounds {
        self.inner.0.borrow_mut().inner_window_bounds()
    }
    fn request_decorations(&self, decorations: WindowDecorations) {
        self.inner.0.borrow_mut().request_decorations(decorations)
    }
    fn start_window_move(&self) {
        self.inner.0.borrow_mut().start_window_move()
    }
    fn can_start_external_drag(&self) -> bool {
        self.inner.0.borrow_mut().can_start_external_drag()
    }
    fn start_external_drag(&self, payload: &ExternalDragPayload) -> bool {
        self.inner.0.borrow_mut().start_external_drag(payload)
    }
    fn start_window_resize(&self, edge: ResizeEdge) {
        self.inner.0.borrow_mut().start_window_resize(edge)
    }
    fn set_exclusive_zone(&self, zone: Pixels) {
        self.inner.0.borrow_mut().set_exclusive_zone(zone)
    }
    fn set_input_region(&self, region: Option<&[Bounds<Pixels>]>) {
        self.inner.0.borrow_mut().set_input_region(region)
    }
    fn window_decorations(&self) -> Decorations {
        self.inner.0.borrow_mut().window_decorations()
    }
    fn set_app_id(&mut self, app_id: &str) {
        self.inner.0.borrow_mut().set_app_id(app_id)
    }
    fn map_window(&mut self) -> anyhow::Result<()> {
        // Last before it shows: GPUI writes the window's size hints while it sets the window up.
        crate::chrome::hold_x11_position(&**self.inner.0.borrow());
        self.inner.0.borrow_mut().map_window()
    }
    fn window_controls(&self) -> WindowControls {
        self.inner.0.borrow_mut().window_controls()
    }
    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.inner.0.borrow_mut().gpu_specs()
    }
    fn insets(&self) -> WindowInsets {
        self.inner.0.borrow_mut().insets()
    }
    fn on_insets_changed(&self, callback: Box<dyn FnMut(WindowInsets)>) {
        self.inner.0.borrow_mut().on_insets_changed(callback)
    }
    fn set_back_handler(&self, callback: Box<dyn FnMut()>) {
        self.inner.0.borrow_mut().set_back_handler(callback)
    }
    fn set_back_enabled(&self, enabled: bool) {
        self.inner.0.borrow_mut().set_back_enabled(enabled)
    }
    fn show_soft_keyboard(&self) {
        self.inner.0.borrow_mut().show_soft_keyboard()
    }
    fn hide_soft_keyboard(&self) {
        self.inner.0.borrow_mut().hide_soft_keyboard()
    }
    fn text_input_state_changed(&self, change: TextInputStateChange) {
        self.inner.0.borrow_mut().text_input_state_changed(change)
    }
    fn play_system_bell(&self) {
        self.inner.0.borrow_mut().play_system_bell()
    }
    fn a11y_init(&self, callbacks: A11yCallbacks) {
        self.inner.0.borrow_mut().a11y_init(callbacks)
    }
    fn a11y_tree_update(&self, tree_update: accesskit::TreeUpdate) {
        self.inner.0.borrow_mut().a11y_tree_update(tree_update)
    }
    fn a11y_update_window_bounds(&self) {
        self.inner.0.borrow_mut().a11y_update_window_bounds()
    }

}
