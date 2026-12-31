use crate::event::WindowEvent;
use crate::event_loop::ActiveEventLoop;
use crate::window::WindowId;

pub trait ApplicationHandler<T: 'static = ()> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop);
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent);
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: T) {}
    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {}
}
