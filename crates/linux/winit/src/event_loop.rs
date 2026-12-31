use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::mpsc;
use std::time::Instant;


use crate::application::ApplicationHandler;
use crate::error::{EventLoopError, OsError};
use crate::monitor::MonitorHandle;
use crate::window::{Window, WindowAttributes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlFlow {
    Poll,
    #[default]
    Wait,
    WaitUntil(Instant),
}

pub struct ActiveEventLoop {
    pub(crate) flow: Cell<ControlFlow>,
    pub(crate) exit: Cell<bool>,
}

impl ActiveEventLoop {
    pub fn exit(&self) {
        self.exit.set(true);
    }
    pub fn set_control_flow(&self, f: ControlFlow) {
        self.flow.set(f);
    }
    pub fn primary_monitor(&self) -> Option<MonitorHandle> {
        let all = lucent_win::desk::monitors();
        all.iter().find(|m| m.primary).or(all.first()).cloned().map(MonitorHandle)
    }
    pub fn available_monitors(&self) -> impl Iterator<Item = MonitorHandle> + use<> {
        lucent_win::desk::monitors().into_iter().map(MonitorHandle)
    }
    pub fn create_window(&self, attrs: WindowAttributes) -> Result<Window, OsError> {
        crate::wl::create_window(attrs).map_err(OsError)
    }
}

pub struct EventLoop<T: 'static> {
    pub(crate) sender: mpsc::Sender<T>,
    pub(crate) receiver: mpsc::Receiver<T>,
    pub(crate) active: ActiveEventLoop,
}

pub struct EventLoopBuilder<T>(PhantomData<T>);

impl<T: 'static> EventLoopBuilder<T> {
    pub fn build(&mut self) -> Result<EventLoop<T>, EventLoopError> {
        let (sender, receiver) = mpsc::channel();
        crate::wl::connect().map_err(OsError)?;
        Ok(EventLoop { sender, receiver, active: ActiveEventLoop { flow: Cell::default(), exit: Cell::new(false) } })
    }
}

impl<T: 'static> EventLoop<T> {
    pub fn with_user_event() -> EventLoopBuilder<T> {
        EventLoopBuilder(PhantomData)
    }
    pub fn set_control_flow(&self, f: ControlFlow) {
        self.active.flow.set(f);
    }
    pub fn create_proxy(&self) -> EventLoopProxy<T> {
        EventLoopProxy(self.sender.clone())
    }
    pub fn run_app<A: ApplicationHandler<T>>(self, app: &mut A) -> Result<(), EventLoopError> {
        crate::wl::run(self, app).map_err(OsError)
    }
}

pub struct EventLoopProxy<T: 'static>(mpsc::Sender<T>);

impl<T: 'static> Clone for EventLoopProxy<T> {
    fn clone(&self) -> Self {
        EventLoopProxy(self.0.clone())
    }
}

#[derive(Debug)]
pub struct EventLoopClosed<T>(pub T);

impl<T: 'static> EventLoopProxy<T> {
    pub fn send_event(&self, e: T) -> Result<(), EventLoopClosed<T>> {
        self.0.send(e).map_err(|e| EventLoopClosed(e.0))?;
        crate::wl::wake();
        Ok(())
    }
}
