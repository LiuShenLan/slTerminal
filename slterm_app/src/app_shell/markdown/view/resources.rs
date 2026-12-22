//! 可见图片与公式的后台任务；所有结果按请求序号和 revision 对账。

use std::future::Future;
use std::sync::Arc;

use super::super::formula::FormulaRequest;
use gpui::{App, Context, RenderImage, Task, WeakEntity};
use image::Frame;

use super::super::local_resource::LocalMarkdownImageRequest;
use super::super::{MarkdownResourceError, MarkdownView};
use crate::app_shell::text_view::MarkdownMode;

fn spawn_resource_completion<T: 'static>(
    owner: &WeakEntity<MarkdownView>,
    cx: &mut App,
    background: impl Future<Output = T> + 'static,
    complete: impl FnOnce(&mut MarkdownView, T, &mut Context<'_, MarkdownView>) + 'static,
) -> Task<()> {
    let target = owner.clone();
    App::spawn(cx, async move |cx| {
        let result = background.await;
        let _ = target.update(cx, |view, cx| complete(view, result, cx));
    })
}

fn request_is_current(entry: Option<&(u64, Task<()>)>, request_id: u64) -> bool {
    entry.is_some_and(|(current, _)| *current == request_id)
}

impl MarkdownView {
    /// 授权代次推进后旧资源授权与已解码位图立即失效，下一次可见请求重新读取当前 grants。
    pub(super) fn sync_resource_authorization(&mut self, _cx: &App) {
        let current = crate::app_shell::authorization::current_generation();
        if self.resource_generation == current {
            return;
        }
        self.resource_generation = current;
        self.images.clear();
        self.image_blocks.clear();
        self.image_failures.clear();
        self.image_tasks.clear();
    }

    pub(super) fn prune_resources(&mut self, visible: std::ops::Range<usize>, overscan: usize) {
        let start = visible.start.saturating_sub(overscan);
        let end = visible.end.saturating_add(overscan);
        for blocks in self.image_blocks.values_mut() {
            blocks.retain(|block| start <= *block && *block < end);
        }
        self.image_blocks.retain(|_, blocks| !blocks.is_empty());
        self.images
            .retain(|url, _| self.image_blocks.contains_key(url));
        self.image_failures
            .retain(|url| self.image_blocks.contains_key(url));
        self.image_tasks
            .retain(|url, _| self.image_blocks.contains_key(url));

        for blocks in self.formula_blocks.values_mut() {
            blocks.retain(|block| start <= *block && *block < end);
        }
        self.formula_blocks.retain(|_, blocks| !blocks.is_empty());
        self.formula_images
            .retain(|key, _| self.formula_blocks.contains_key(key));
        self.formula_failures
            .retain(|key| self.formula_blocks.contains_key(key));
        self.formula_tasks
            .retain(|key, _| self.formula_blocks.contains_key(key));
    }

    fn allocate_resource_id(&mut self) -> u64 {
        self.next_resource_id = self
            .next_resource_id
            .checked_add(1)
            .expect("Markdown 资源请求序号不得耗尽");
        self.next_resource_id
    }

    pub(super) fn image(&self, url: &str) -> Option<Arc<RenderImage>> {
        self.images.get(url).cloned()
    }

    pub(super) fn ensure_image(
        &mut self,
        block: usize,
        url: &str,
        owner: &WeakEntity<MarkdownView>,
        cx: &mut App,
    ) {
        if self.mode != MarkdownMode::Render {
            return;
        }
        self.sync_resource_authorization(cx);
        self.image_blocks
            .entry(url.to_owned())
            .or_default()
            .insert(block);
        if self.images.contains_key(url)
            || self.image_failures.contains(url)
            || self.image_tasks.contains_key(url)
        {
            return;
        }
        let remote = url.starts_with("http://") || url.starts_with("https://");
        let generation = self.remote_image_generations.get(url).copied();
        if remote && generation.is_none() {
            return;
        }
        self.schedule_image(url.to_owned(), false, generation, owner.clone(), cx);
    }

    pub(super) fn load_image_on_click(
        &mut self,
        url: &str,
        owner: &WeakEntity<MarkdownView>,
        cx: &mut App,
    ) {
        self.sync_resource_authorization(cx);
        // 已加载或已有在途请求：重复点击只保留原请求，不重启网络/绑定代次。
        if self.images.contains_key(url) || self.image_tasks.contains_key(url) {
            return;
        }
        self.image_failures.remove(url);
        let remote = url.starts_with("http://") || url.starts_with("https://");
        let generation = if remote {
            let generation = self
                .remote_image_generations
                .get(url)
                .copied()
                .unwrap_or(0)
                .checked_add(1)
                .expect("远程图片授权代次不得耗尽");
            self.remote_image_generations
                .insert(url.to_owned(), generation);
            Some(generation)
        } else {
            None
        };
        self.schedule_image(url.to_owned(), remote, generation, owner.clone(), cx);
    }

    fn schedule_image(
        &mut self,
        url: String,
        fetch_remote: bool,
        generation: Option<u64>,
        owner: WeakEntity<MarkdownView>,
        cx: &mut App,
    ) {
        let request_id = self.allocate_resource_id();
        let revision = self.revision;
        let document_id = self.document_id;
        let location = self.location.clone();
        let local_resource = !(fetch_remote || generation.is_some() || url.starts_with("data:"));
        let grants = if local_resource {
            (self.resource_grants)(cx)
        } else {
            Vec::new()
        };
        let services = self.render_services.images.clone();
        let task_url = url.clone();
        let request = if local_resource {
            match LocalMarkdownImageRequest::from_markdown(&location, &url) {
                Ok(request) => Some(request),
                Err(_) => {
                    self.image_failures.insert(url);
                    return;
                }
            }
        } else {
            None
        };
        let background = cx.background_executor().spawn(async move {
            let loaded = services
                .lock()
                .map_err(|_| MarkdownResourceError::Read)
                .and_then(|mut service| {
                    if fetch_remote {
                        service.fetch_remote_on_click(
                            document_id,
                            &task_url,
                            generation.unwrap_or(0),
                        )
                    } else if generation.is_some() {
                        service
                            .peek_remote(document_id, &task_url, generation.unwrap_or(0))
                            .ok_or(MarkdownResourceError::Unauthorized)
                    } else if task_url.starts_with("data:") {
                        service.load_data_image(&task_url)
                    } else {
                        service.load(request.as_ref().expect("本地图片必须具有请求"), &grants)
                    }
                });
            loaded.map(|loaded| {
                let mut pixels = loaded.pixels().as_ref().clone();
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                Arc::new(RenderImage::new([Frame::new(pixels)]))
            })
        });
        let completed_url = url.clone();
        let task = spawn_resource_completion(&owner, cx, background, move |view, result, cx| {
            view.complete_image(&completed_url, request_id, revision, result, cx);
        });
        self.image_tasks.insert(url, (request_id, task));
    }

    pub(super) fn complete_image(
        &mut self,
        url: &str,
        request_id: u64,
        revision: u64,
        result: Result<Arc<RenderImage>, MarkdownResourceError>,
        cx: &mut gpui::Context<'_, MarkdownView>,
    ) {
        if !request_is_current(self.image_tasks.get(url), request_id) || self.revision != revision {
            return;
        }
        self.image_tasks.remove(url);
        match result {
            Ok(image) => {
                self.images.insert(url.to_owned(), image);
            }
            Err(_) => {
                self.image_failures.insert(url.to_owned());
            }
        }
        cx.notify();
    }

    pub(super) fn formula(&self, key: [u8; 32]) -> Option<Arc<RenderImage>> {
        self.formula_images.get(&key).cloned()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ensure_formula(
        &mut self,
        block: usize,
        source: &str,
        display: bool,
        font_size: f32,
        scale_factor: f32,
        color: [u8; 3],
        owner: &WeakEntity<MarkdownView>,
        cx: &mut App,
    ) -> [u8; 32] {
        let zoom = self.zoom as f32 / 1_000.0;
        let request = FormulaRequest::new(
            source,
            display,
            font_size,
            scale_factor,
            zoom,
            self.theme_revision,
            color,
        );
        let key = request.key();
        if self.mode != MarkdownMode::Render {
            return key;
        }
        self.formula_blocks.entry(key).or_default().insert(block);
        if !self.formula_can_schedule(key) {
            return key;
        }
        let Some(cache) = self.render_services.formulas.clone() else {
            self.formula_failures.insert(key);
            return key;
        };
        let request_id = self.allocate_resource_id();
        let revision = self.revision;
        let background = cx.background_executor().spawn(async move {
            cache
                .lock()
                .map_err(|_| ())
                .and_then(|mut cache| cache.render(&request).map_err(|_| ()))
                .and_then(|bitmap| {
                    let image = image::RgbaImage::from_raw(
                        bitmap.width,
                        bitmap.height,
                        bitmap.pixels.clone(),
                    )
                    .ok_or(())?;
                    Ok(Arc::new(RenderImage::new([Frame::new(image)])))
                })
        });
        let task = spawn_resource_completion(owner, cx, background, move |view, result, cx| {
            view.complete_formula(key, request_id, revision, result, cx);
        });
        self.formula_tasks.insert(key, (request_id, task));
        key
    }

    pub(super) fn complete_formula(
        &mut self,
        key: [u8; 32],
        request_id: u64,
        revision: u64,
        result: Result<Arc<RenderImage>, ()>,
        cx: &mut gpui::Context<'_, MarkdownView>,
    ) {
        if !request_is_current(self.formula_tasks.get(&key), request_id)
            || self.revision != revision
        {
            return;
        }
        self.formula_tasks.remove(&key);
        match result {
            Ok(image) => {
                self.formula_images.insert(key, image);
                self.formula_failures.remove(&key);
                self.formula_attempts.remove(&key);
            }
            Err(()) => {
                self.formula_failures.insert(key);
                let attempts = self.formula_attempts.entry(key).or_default();
                *attempts = attempts.saturating_add(1);
            }
        }
        cx.notify();
    }

    /// 公式可调度：已成功或在途时不重发；失败后允许有限次自动重试。
    pub(super) fn formula_can_schedule(&self, key: [u8; 32]) -> bool {
        const MAX_FORMULA_RETRIES: u32 = 2;
        if self.formula_images.contains_key(&key) || self.formula_tasks.contains_key(&key) {
            return false;
        }
        !self.formula_failures.contains(&key)
            || self
                .formula_attempts
                .get(&key)
                .is_some_and(|attempts| *attempts < MAX_FORMULA_RETRIES)
    }
}
