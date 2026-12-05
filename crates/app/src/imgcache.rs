//! Bounded image cache. gpui's default keeps every decoded image for the life of the window,
//! so scrolling a big library would hold every cover in memory and on the GPU. This keeps the
//! most recently drawn `cap` images and frees the rest.
use futures::FutureExt;
use gpui::{
    App, AppContext, Asset, Entity, ImageCache, ImageCacheError, ImageCacheItem, ImgResourceLoader,
    RenderImage, Resource, Window,
};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

pub struct LruImages {
    items: HashMap<u64, (ImageCacheItem, u64)>,
    tick: u64,
    cap: usize,
}

impl LruImages {
    pub fn new(cap: usize, cx: &mut App) -> Entity<Self> {
        let e = cx.new(|_| Self {
            items: HashMap::new(),
            tick: 0,
            cap,
        });
        cx.observe_release(&e, |c, cx| {
            for (_, (mut item, _)) in c.items.drain() {
                if let Some(Ok(img)) = item.get() {
                    cx.drop_image(img, None);
                }
            }
        })
        .detach();
        e
    }

    /// Keys of the least recently used entries to drop so `len` falls to 90% of `cap`.
    fn victims(&self) -> Vec<u64> {
        let keep = self.cap * 9 / 10;
        if self.items.len() <= self.cap {
            return Vec::new();
        }
        let mut by_age: Vec<(u64, u64)> = self.items.iter().map(|(k, (_, t))| (*t, *k)).collect();
        by_age.sort_unstable();
        by_age
            .into_iter()
            .take(self.items.len() - keep)
            .map(|(_, k)| k)
            .collect()
    }
}

impl ImageCache for LruImages {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.tick += 1;
        let key = {
            let mut h = DefaultHasher::new();
            resource.hash(&mut h);
            h.finish()
        };
        if let Some((item, used)) = self.items.get_mut(&key) {
            *used = self.tick;
            return item.get();
        }
        let fut = ImgResourceLoader::load(resource.clone(), cx);
        let task = cx.background_executor().spawn(fut).shared();
        self.items
            .insert(key, (ImageCacheItem::Loading(task.clone()), self.tick));
        for k in self.victims() {
            if let Some((mut item, _)) = self.items.remove(&k) {
                if let Some(Ok(img)) = item.get() {
                    cx.drop_image(img, Some(window));
                }
            }
        }
        // Redraw the view that asked once the image is ready.
        let view = window.current_view();
        window
            .spawn(cx, async move |cx| {
                let _ = task.await;
                cx.on_next_frame(move |_, cx| cx.notify(view));
            })
            .detach();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_down_to_ninety_percent() {
        let mut c = LruImages {
            items: HashMap::new(),
            tick: 0,
            cap: 10,
        };
        for k in 0..12u64 {
            c.items.insert(
                k,
                (
                    ImageCacheItem::Loaded(Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                        "x"
                    ))))),
                    k,
                ),
            );
        }
        let mut v = c.victims();
        v.sort_unstable();
        assert_eq!(v, vec![0, 1, 2]); // 12 -> 9 keeps the newest
        c.items.retain(|k, _| *k >= 9);
        assert!(c.victims().is_empty());
    }
}
