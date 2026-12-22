//! Time consuming task management.

use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};

#[cfg(target_arch = "wasm32")]
use std::pin::Pin;

#[cfg(target_arch = "wasm32")]
struct WasmFuture<T>(Mutex<Option<Pin<Box<dyn Future<Output = T> + Send>>>>);

pub struct Task<T: Send + 'static> {
    res: Arc<Mutex<Option<T>>>,
    #[cfg(target_arch = "wasm32")]
    fut: Arc<WasmFuture<T>>,
}

impl<T: Send + 'static> Clone for Task<T> {
    fn clone(&self) -> Self {
        Self {
            res: Arc::clone(&self.res),
            #[cfg(target_arch = "wasm32")]
            fut: Arc::clone(&self.fut),
        }
    }
}

impl<T: Send + 'static> Task<T> {
    pub fn new(future: impl Future<Output = T> + Send + 'static) -> Self {
        let arc = Arc::new(Mutex::new(None));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let arc_clone = Arc::clone(&arc);
            tokio::spawn(async move {
                let result = future.await;
                *arc_clone.lock().unwrap() = Some(result);
            });
            Self { res: arc }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let mut boxed: Pin<Box<dyn Future<Output = T> + Send>> = Box::pin(future);
            if let Some(result) = crate::ext::poll_future(boxed.as_mut()) {
                *arc.lock().unwrap() = Some(result);
                Self {
                    res: arc,
                    fut: Arc::new(WasmFuture(Mutex::new(None))),
                }
            } else {
                Self {
                    res: arc,
                    fut: Arc::new(WasmFuture(Mutex::new(Some(boxed)))),
                }
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn poll_wasm(&self) {
        if self.res.lock().unwrap().is_some() {
            return;
        }
        let mut guard = self.fut.0.lock().unwrap();
        if let Some(fut) = guard.as_mut() {
            if let Some(result) = crate::ext::poll_future(fut.as_mut()) {
                *self.res.lock().unwrap() = Some(result);
                *guard = None;
            }
        }
    }

    pub fn pending() -> Self {
        Self::new(std::future::pending())
    }

    pub fn ok(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        self.poll_wasm();
        self.res.lock().unwrap().is_some()
    }

    pub fn take(&mut self) -> Option<T> {
        #[cfg(target_arch = "wasm32")]
        self.poll_wasm();
        self.res.lock().unwrap().take()
    }

    pub fn get(&self) -> MutexGuard<'_, Option<T>> {
        #[cfg(target_arch = "wasm32")]
        self.poll_wasm();
        self.res.lock().unwrap()
    }
}

impl<T: Send + Clone + 'static> Task<T> {
    pub fn clone_result(&self) -> Option<T> {
        #[cfg(target_arch = "wasm32")]
        self.poll_wasm();
        self.res.lock().unwrap().clone()
    }
}
