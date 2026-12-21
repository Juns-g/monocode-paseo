//! BinaryFileView's image canvas and native video player. No file is executed
//! as HTML; playback is paused when its tab leaves the visible workspace.
use super::*;
use crate::popover::{Anchor, AnchorSlot, Menu, MenuAction, MenuEvent, menu_popover};
use gpui::{
    Bounds, ClipboardEntry, ClipboardItem, ExternalPaths, ImageSource, MouseButton, Point,
    RenderImage, ScrollHandle, ScrollWheelEvent, canvas, fill, point, size,
};
use std::io::Write as _;
use std::path::Path;

#[cfg(target_os = "macos")]
#[path = "video.rs"]
mod video;

const CLIPBOARD_STAGE_DIR: &str = "monocode-clipboard";
const CLIPBOARD_STAGE_LIMIT: usize = 24;
const MAX_LOCAL_CLIPBOARD_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

fn expand_local_path(raw: &str) -> PathBuf {
    if (raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\"))
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        let suffix = raw
            .strip_prefix("~/")
            .or_else(|| raw.strip_prefix("~\\"))
            .unwrap_or("");
        return if suffix.is_empty() {
            PathBuf::from(home)
        } else {
            PathBuf::from(home).join(suffix)
        };
    }
    PathBuf::from(raw)
}

fn canonical_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Ico => "ico",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Svg => "svg",
        ImageFormat::Pnm => "pnm",
    }
}

fn extension_matches_format(ext: &str, format: ImageFormat) -> bool {
    match format {
        ImageFormat::Png => ext.eq_ignore_ascii_case("png"),
        ImageFormat::Jpeg => ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"),
        ImageFormat::Webp => ext.eq_ignore_ascii_case("webp"),
        ImageFormat::Gif => ext.eq_ignore_ascii_case("gif"),
        ImageFormat::Bmp => ext.eq_ignore_ascii_case("bmp"),
        ImageFormat::Ico => ext.eq_ignore_ascii_case("ico"),
        ImageFormat::Tiff => ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff"),
        ImageFormat::Svg => ext.eq_ignore_ascii_case("svg"),
        ImageFormat::Pnm => {
            ext.eq_ignore_ascii_case("pnm")
                || ext.eq_ignore_ascii_case("pbm")
                || ext.eq_ignore_ascii_case("pgm")
                || ext.eq_ignore_ascii_case("ppm")
        }
    }
}

fn clipboard_filename(hint: Option<&str>, format: ImageFormat) -> String {
    let ext = canonical_extension(format);
    let raw = hint
        .map(|raw| {
            let trimmed = raw.trim();
            let without_query = if trimmed.starts_with("http://") || trimmed.starts_with("https://")
            {
                trimmed.split(['?', '#']).next().unwrap_or(trimmed)
            } else {
                trimmed
            };
            without_query
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(without_query)
        })
        .unwrap_or("");
    let cleaned: String = raw
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '\0'))
        .collect();
    let cleaned = cleaned.trim().to_owned();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return format!("image.{ext}");
    }
    let path = Path::new(&cleaned);
    if let Some(existing) = path.extension().and_then(|e| e.to_str())
        && extension_matches_format(existing, format)
    {
        return cleaned;
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .unwrap_or("image");
    format!("{stem}.{ext}")
}

fn stage_image_for_clipboard(image: &Image, hint: Option<&str>) -> std::io::Result<PathBuf> {
    let base = std::env::temp_dir().join(CLIPBOARD_STAGE_DIR);
    create_private_dir(&base)?;
    let key = format!("{:016x}", image.id());
    let subdir = base.join(&key);
    create_private_dir(&subdir)?;

    let filename = clipboard_filename(hint, image.format);
    let target = subdir.join(filename);
    let already_valid = std::fs::metadata(&target)
        .map(|meta| meta.is_file() && meta.len() == image.bytes.len() as u64)
        .unwrap_or(false);
    if !already_valid {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = subdir.join(format!(".tmp-{}-{stamp}", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        if let Err(err) = file.write_all(&image.bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        drop(file);
        if let Err(err) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
    }
    prune_clipboard_stage_dir(&base, &key);
    Ok(target)
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn prune_clipboard_stage_dir(base: &Path, keep_key: &str) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            if entry.file_name().to_str() == Some(keep_key) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, entry.path()))
        })
        .collect();
    if dirs.len() < CLIPBOARD_STAGE_LIMIT {
        return;
    }
    dirs.sort_by_key(|(modified, _)| *modified);
    let excess = dirs.len().saturating_sub(CLIPBOARD_STAGE_LIMIT - 1);
    for (_, path) in dirs.into_iter().take(excess) {
        let _ = std::fs::remove_dir_all(path);
    }
}

fn detect_image_format(bytes: &[u8], path: &Path) -> ImageFormat {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageFormat::Png
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        ImageFormat::Jpeg
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ImageFormat::Gif
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        ImageFormat::Webp
    } else if bytes.starts_with(b"BM") {
        ImageFormat::Bmp
    } else if bytes.starts_with(b"\x00\x00\x01\x00") {
        ImageFormat::Ico
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        ImageFormat::Tiff
    } else {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("jpg" | "jpeg") => ImageFormat::Jpeg,
            Some("webp") => ImageFormat::Webp,
            Some("gif") => ImageFormat::Gif,
            Some("bmp") => ImageFormat::Bmp,
            Some("ico") => ImageFormat::Ico,
            Some("tif" | "tiff") => ImageFormat::Tiff,
            Some("svg") => ImageFormat::Svg,
            _ => ImageFormat::Png,
        }
    }
}

fn read_local_image(path: &Path) -> Option<Image> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LOCAL_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_LOCAL_CLIPBOARD_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_LOCAL_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    let format = detect_image_format(&bytes, path);
    Some(Image::from_bytes(format, bytes))
}

/// Copies an image as a file reference on macOS (staging remote/in-memory
/// images under a temporary directory with their original filename so Finder,
/// Feishu, and browsers preserve filename and lossless bytes). Falls back to
/// raw image data when staging fails or on non-macOS platforms.
pub(crate) fn copy_image_file(
    path: Option<&str>,
    image: Option<&Arc<Image>>,
    fallback_name: Option<&str>,
    cx: &mut App,
) -> bool {
    let local_file = path
        .filter(|raw| !monocode_core::files::remote::is_remote(Path::new(raw)))
        .map(expand_local_path)
        .filter(|local| local.is_file());

    if cfg!(any(target_os = "macos", test)) {
        if let Some(local) = local_file {
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                    vec![local].into(),
                ))],
            });
            return true;
        }
        if let Some(image) = image {
            let hint = path.or(fallback_name);
            if let Ok(staged) = stage_image_for_clipboard(image, hint) {
                cx.write_to_clipboard(ClipboardItem {
                    entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                        vec![staged].into(),
                    ))],
                });
                return true;
            }
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image((**image).clone())],
            });
            return true;
        }
        return false;
    }

    copy_image_data(image, local_file.as_deref(), cx)
}

/// Copies decoded/encoded image bytes directly to the clipboard (`ClipboardEntry::Image`),
/// suitable for apps that read raw image data rather than file URLs.
pub(crate) fn copy_image_data(
    image: Option<&Arc<Image>>,
    local_path: Option<&Path>,
    cx: &mut App,
) -> bool {
    if let Some(image) = image {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image((**image).clone())],
        });
        return true;
    }
    if let Some(local) = local_path.and_then(|p| {
        let raw = p.to_string_lossy();
        (!monocode_core::files::remote::is_remote(p)).then(|| expand_local_path(&raw))
    }) && let Some(loaded) = read_local_image(&local)
    {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::Image(loaded)],
        });
        return true;
    }
    false
}

pub(super) fn prepare_document(doc: Document) -> Result<Document, String> {
    #[cfg(target_os = "macos")]
    if let Document::Image {
        ref bytes,
        format: "avif",
        original_size,
        ..
    } = doc
    {
        use objc2::AnyThread;
        use objc2_app_kit::NSImage;
        let data = objc2_foundation::NSData::with_bytes(bytes);
        let image =
            NSImage::initWithData(NSImage::alloc(), &data).ok_or("Couldn’t decode this image")?;
        let dimensions = image.size();
        let data = image
            .TIFFRepresentation()
            .ok_or("Couldn’t decode this image")?;
        return Ok(Document::Image {
            bytes: data.to_vec(),
            format: "tiff",
            original_size,
            width: dimensions.width as u32,
            height: dimensions.height as u32,
        });
    }
    Ok(doc)
}

pub(super) enum MediaEvent {
    Retry,
}
pub(super) struct MediaPreview {
    path: String,
    image: Option<Arc<Image>>,
    /// Decoded here rather than by `img(Image)`: GPUI keeps those decodes and
    /// sprites for the life of the app, and closing a tab must give them back.
    decoded: Option<Arc<RenderImage>>,
    width: u32,
    height: u32,
    size: u64,
    format: String,
    zoom: Option<f32>,
    bounds: AnchorSlot,
    scroll: ScrollHandle,
    pointer: Option<Point<gpui::Pixels>>,
    visible: bool,
    copied: bool,
    copied_timer: Option<Task<()>>,
    modified: Option<std::time::SystemTime>,
    duration: Option<f64>,
    failed: bool,
    menu: Option<(Point<gpui::Pixels>, Entity<Menu>, Subscription)>,
    #[cfg(target_os = "macos")]
    video: Option<video::Video>,
    _poll: Option<Task<()>>,
    _source: Option<Arc<document::TemporaryMedia>>,
}
impl EventEmitter<MediaEvent> for MediaPreview {}
fn file_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    let units = ["KB", "MB", "GB"];
    while value >= 1024. && unit < 2 {
        value /= 1024.;
        unit += 1;
    }
    if value < 10. {
        format!("{value:.1} {}", units[unit])
    } else {
        format!("{value:.0} {}", units[unit])
    }
}
impl MediaPreview {
    pub(super) fn image(
        path: String,
        image: Arc<Image>,
        width: u32,
        height: u32,
        bytes: usize,
        format: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let renderer = cx.svg_renderer();
        let encoded = image.clone();
        let work = cx
            .background_executor()
            .spawn(async move { encoded.to_image_data(renderer).ok() });
        cx.spawn(async move |this, cx| {
            let decoded = work.await;
            let _ = this.update(cx, |this, cx| {
                this.decoded = decoded;
                cx.notify();
            });
        })
        .detach();
        cx.on_release(|this, cx| {
            if let Some(decoded) = this.decoded.take() {
                cx.drop_image(decoded, None);
            }
        })
        .detach();
        Self {
            path,
            image: Some(image),
            decoded: None,
            width,
            height,
            size: bytes as u64,
            format: format.into(),
            zoom: None,
            bounds: Default::default(),
            scroll: Default::default(),
            pointer: None,
            visible: true,
            copied: false,
            copied_timer: None,
            modified: None,
            duration: None,
            failed: false,
            menu: None,
            #[cfg(target_os = "macos")]
            video: None,
            _poll: None,
            _source: None,
        }
    }
    pub(super) fn video(
        path: String,
        bytes: u64,
        modified: Option<std::time::SystemTime>,
        source: Option<Arc<document::TemporaryMedia>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            format: PathBuf::from(&path)
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path: path.clone(),
            image: None,
            decoded: None,
            width: 0,
            height: 0,
            size: bytes,
            zoom: None,
            bounds: Default::default(),
            scroll: Default::default(),
            pointer: None,
            visible: true,
            copied: false,
            copied_timer: None,
            modified,
            duration: None,
            failed: false,
            menu: None,
            #[cfg(target_os = "macos")]
            video: Some(video::Video::new(
                source
                    .as_ref()
                    .map(|source| source.path().to_string_lossy().into_owned())
                    .unwrap_or(path),
            )),
            _poll: None,
            _source: source,
        };
        this._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        #[cfg(target_os = "macos")]
                        if this.visible
                            && let Some(video) = &this.video
                            && let Some((width, height, duration, failed)) = video.metadata()
                            && (this.width != width
                                || this.height != height
                                || this.duration != Some(duration)
                                || this.failed != failed)
                        {
                            this.width = width;
                            this.height = height;
                            this.duration = Some(duration);
                            this.failed = failed;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        this
    }
    pub(super) fn same_video(&self, size: u64, modified: Option<std::time::SystemTime>) -> bool {
        self.image.is_none() && self.size == size && self.modified == modified
    }
    pub(super) fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        #[cfg(target_os = "macos")]
        if !visible && let Some(video) = &self.video {
            video.hide();
        }
    }
    fn scale(&self) -> f32 {
        self.zoom.unwrap_or_else(|| {
            self.bounds.get().map_or(1., |b| {
                ((b.size.width.as_f32() - 32.) / self.width.max(1) as f32)
                    .min((b.size.height.as_f32() - 32.) / self.height.max(1) as f32)
                    .clamp(0.001, 1.)
            })
        })
    }
    fn zoom_at(
        &mut self,
        value: Option<f32>,
        anchor: Option<Point<gpui::Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let old_scale = self.scale();
        let old_offset = self.scroll.offset();
        let previous = self.zoom;
        self.zoom = value.map(|v| v.clamp(0.1, 16.));
        if let Some(bounds) = self.bounds.get() {
            let pointer = anchor.unwrap_or(bounds.center());
            let position = |scale: f32| {
                point(
                    bounds.left()
                        + px(16.
                            + ((bounds.size.width.as_f32() - 32. - self.width as f32 * scale)
                                / 2.)
                                .max(0.)),
                    bounds.top()
                        + px(16.
                            + ((bounds.size.height.as_f32() - 32. - self.height as f32 * scale)
                                / 2.)
                                .max(0.)),
                )
            };
            let local = pointer - position(old_scale) - old_offset;
            let new_scale = self.scale();
            let offset = pointer - position(new_scale) - local * (new_scale / old_scale);
            self.scroll.set_offset(if value.is_none() {
                point(px(0.), px(0.))
            } else {
                point(offset.x.min(px(0.)), offset.y.min(px(0.)))
            });
        }
        if previous != self.zoom {
            cx.notify();
        }
    }
    pub(super) fn is_image(&self) -> bool {
        self.image.is_some()
    }
    fn mark_copied(&mut self, cx: &mut Context<Self>) {
        self.copied = true;
        self.copied_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.copied = false;
                this.copied_timer = None;
                cx.notify();
            });
        }));
    }
    pub(super) fn copy_original(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        if copy_image_file(Some(&self.path), self.image.as_ref(), None, cx) {
            self.mark_copied(cx);
        }
        cx.notify();
    }
    fn copy_image(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        if copy_image_data(self.image.as_ref(), None, cx) {
            self.mark_copied(cx);
        }
        cx.notify();
    }
    fn image_menu(&mut self, at: Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = vec![MenuAction::new("copy-original", "Copy Original File").into()];
        if self.image.is_some() {
            items.push(MenuAction::new("copy-image", "Copy Image").into());
        }
        let menu = cx.new(|cx| Menu::new("Image actions", items, window, cx));
        let sub = cx.subscribe(&menu, |this, _, event: &MenuEvent, cx| {
            if let MenuEvent::Picked(id, _) = event {
                match id.as_ref() {
                    "copy-image" => this.copy_image(cx),
                    _ => this.copy_original(cx),
                }
            } else {
                this.menu = None;
                cx.notify();
            }
        });
        self.menu = Some((at, menu, sub));
        cx.stop_propagation();
        cx.notify();
    }
    pub(super) fn zoom_key(&mut self, e: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        if self.image.is_none()
            || (!e.keystroke.modifiers.platform && !e.keystroke.modifiers.control)
        {
            return;
        }
        match e.keystroke.key.as_str() {
            "+" | "=" => self.zoom_at(Some(self.scale() * 1.5), self.pointer, cx),
            "-" => self.zoom_at(Some(self.scale() / 1.5), self.pointer, cx),
            "0" => self.zoom_at(None, None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
    fn wheel(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.modifiers.control || e.modifiers.platform {
            let delta = e.delta.pixel_delta(px(16.)).y.as_f32();
            self.zoom_at(
                Some(self.scale() * (-delta * 0.01).exp()),
                Some(e.position),
                cx,
            );
            cx.stop_propagation();
        } else {
            cx.propagate();
        }
    }
}
impl gpui::Render for MediaPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_image = self.image.is_some();
        #[cfg(target_os = "macos")]
        if self.failed
            && let Some(video) = &self.video
        {
            video.hide();
        }
        #[cfg(target_os = "macos")]
        if !window.is_window_active()
            && let Some(video) = &self.video
        {
            video.pause();
        }
        let body = if self.image.is_some() {
            let source = match &self.decoded {
                Some(decoded) => ImageSource::Render(decoded.clone()),
                None => ImageSource::Custom(Arc::new(|_, _| None)),
            };
            let bounds = self.bounds.clone();
            let viewport_scroll = self.scroll.clone();
            let entity = cx.entity().downgrade();
            let scale = self.scale();
            let view_size = self
                .bounds
                .get()
                .map(|b| b.size)
                .unwrap_or(size(px(400.), px(300.)));
            div()
                .id("media-image-viewport")
                .relative()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_scroll()
                .track_scroll(&self.scroll)
                .on_scroll_wheel(cx.listener(Self::wheel))
                .on_pinch(cx.listener(|this, e: &gpui::PinchEvent, _, cx| {
                    this.zoom_at(Some(this.scale() * (1. + e.delta)), Some(e.position), cx);
                    cx.stop_propagation();
                }))
                .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, _| {
                    this.pointer = Some(e.position)
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, e: &gpui::MouseDownEvent, w, cx| {
                        this.image_menu(e.position, w, cx)
                    }),
                )
                .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| {
                    if !e.keystroke.modifiers.platform && !e.keystroke.modifiers.control {
                        return;
                    }
                    match e.keystroke.key.as_str() {
                        "+" | "=" => this.zoom_at(Some(this.scale() * 1.5), this.pointer, cx),
                        "-" => this.zoom_at(Some(this.scale() / 1.5), this.pointer, cx),
                        "0" => this.zoom_at(None, None, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, w, cx| {
                            let b = viewport_scroll.bounds();
                            if bounds.get() != Some(b) {
                                bounds.set(Some(b));
                                let _ = entity.update(cx, |_, cx| cx.notify());
                            }
                            let tile = 8.;
                            for row in 0..(b.size.height.as_f32() / tile).ceil() as usize {
                                for col in 0..(b.size.width.as_f32() / tile).ceil() as usize {
                                    if (row + col) % 2 == 0 {
                                        w.paint_quad(fill(
                                            Bounds::new(
                                                b.origin
                                                    + point(
                                                        px(col as f32 * tile),
                                                        px(row as f32 * tile),
                                                    ),
                                                size(px(tile), px(tile)),
                                            ),
                                            gpui::rgba(0x8080801a),
                                        ));
                                    }
                                }
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    div()
                        .p_4()
                        .w(px(
                            (self.width as f32 * scale + 32.).max(view_size.width.as_f32())
                        ))
                        .h(px(
                            (self.height as f32 * scale + 32.).max(view_size.height.as_f32())
                        ))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(source)
                                .w(px(self.width.max(1) as f32 * scale))
                                .h(px(self.height.max(1) as f32 * scale))
                                .object_fit(ObjectFit::Contain)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                                        this.zoom_at(
                                            if this.zoom.is_none() { Some(1.) } else { None },
                                            Some(e.position),
                                            cx,
                                        );
                                    }),
                                ),
                        ),
                )
                .into_any_element()
        } else if self.failed {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .p_6()
                .text_size(px(12.))
                .text_color(content(0.5))
                .child("Couldn’t play this video")
                .child("This video’s format or codec is unsupported, or the file is damaged.")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("retry-video")
                                .role(Role::Button)
                                .aria_label("Retry")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(content(0.1))
                                .child("Retry")
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(MediaEvent::Retry))),
                        )
                        .child(
                            div()
                                .id("open-video-externally")
                                .role(Role::Button)
                                .aria_label("Open externally")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(content(0.1))
                                .child("Open externally")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.open_url(&format!(
                                        "file://{}",
                                        this.path
                                            .replace('%', "%25")
                                            .replace(' ', "%20")
                                            .replace('#', "%23")
                                            .replace('?', "%3F")
                                    ))
                                })),
                        )
                        .child(
                            div()
                                .id("reveal-video")
                                .role(Role::Button)
                                .aria_label("Reveal")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(content(0.1))
                                .child("Reveal")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let path = PathBuf::from(&this.path);
                                    cx.background_executor()
                                        .spawn(async move {
                                            let _ = monocode_core::files::reveal_path(&path);
                                        })
                                        .detach();
                                })),
                        )
                        .child(
                            div()
                                .id("copy-video-path")
                                .role(Role::Button)
                                .aria_label("Copy path")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(content(0.1))
                                .child("Copy path")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        this.path.clone(),
                                    ))
                                })),
                        ),
                )
                .into_any_element()
        } else {
            #[cfg(target_os = "macos")]
            {
                self.video
                    .as_ref()
                    .map(|v| v.element())
                    .unwrap_or_else(|| div().into_any_element())
            }
            #[cfg(not(target_os = "macos"))]
            {
                div()
                    .flex_1()
                    .child("Video playback is unavailable on this platform")
                    .into_any_element()
            }
        };
        let footer = div()
            .h(px(32.))
            .px_3()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_3()
            .border_t_1()
            .border_color(stroke())
            .text_size(px(11.))
            .text_color(content(0.5))
            .child(if self.width > 0 {
                format!("{} × {}", self.width, self.height)
            } else {
                "—".into()
            })
            .when_some(
                self.duration.filter(|d| d.is_finite() && *d >= 0.),
                |d, duration| {
                    d.child(format!(
                        "{}:{:02}",
                        duration as u64 / 60,
                        duration as u64 % 60
                    ))
                },
            )
            .child(file_size(self.size))
            .child(self.format.to_uppercase())
            .child(div().flex_1())
            .when(is_image, |d| {
                d.child(
                    icon_action(
                        "copy-original-image",
                        if self.copied {
                            "Copied"
                        } else if cfg!(target_os = "macos") {
                            "Copy original file"
                        } else {
                            "Copy image"
                        },
                        if self.copied { "check" } else { "copy" },
                        true,
                    )
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.copy_original(cx))),
                )
                .child(
                    icon_action("image-zoom-out", "Zoom out", "minus", true).on_click(cx.listener(
                        |this, _, _, cx| this.zoom_at(Some(this.scale() / 1.5), None, cx),
                    )),
                )
                .child(
                    div()
                        .id("image-fit")
                        .role(Role::Button)
                        .aria_label("Fit to window")
                        .w(px(44.))
                        .text_center()
                        .child(
                            self.zoom
                                .map_or("Fit".into(), |z| format!("{:.0}%", z * 100.)),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.zoom_at(None, None, cx))),
                )
                .child(
                    icon_action("image-zoom-in", "Zoom in", "plus", true).on_click(cx.listener(
                        |this, _, _, cx| this.zoom_at(Some(this.scale() * 1.5), None, cx),
                    )),
                )
            });
        div()
            .relative()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &crate::input::Copy, _, cx| {
                if this.is_image() {
                    this.copy_original(cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(body)
            .child(footer)
            .children(
                self.menu
                    .as_ref()
                    .map(|(at, menu, _)| menu_popover(menu, Anchor::Point(*at), cx).gap(0.)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, WindowBounds, WindowOptions};
    #[gpui::test]
    fn image_zoom_clamps_preserves_the_pointer_and_fits_after_panning(cx: &mut TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(400.), px(300.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        MediaPreview::image(
                            "/tmp/image.png".into(),
                            Arc::new(Image::from_bytes(
                                ImageFormat::Png,
                                include_bytes!("../../assets/monocode.png").to_vec(),
                            )),
                            800,
                            400,
                            1024,
                            "png",
                            cx,
                        )
                    })
                },
            )
            .unwrap()
        });
        cx.run_until_parked();
        window
            .update(cx, |m, _, cx| {
                let bounds = m.bounds.get().unwrap();
                let old_scale = m.scale();
                let anchor = bounds.center();
                m.zoom_at(Some(old_scale * 2.), Some(anchor), cx);
                assert!(m.scroll.offset().x < px(0.));
                m.zoom_at(Some(100.), None, cx);
                assert_eq!(m.zoom, Some(16.));
                m.zoom_at(Some(0.001), None, cx);
                assert_eq!(m.zoom, Some(0.1));
                m.zoom_at(None, None, cx);
                assert_eq!(m.zoom, None);
                assert_eq!(m.scroll.offset(), point(px(0.), px(0.)));
                assert!((m.scale() - old_scale).abs() < 0.001);
            })
            .unwrap();
        assert_eq!(file_size(1024), "1.0 KB");
        assert_eq!(file_size(24 * 1024), "24 KB");
    }

    #[gpui::test]
    fn copy_original_writes_local_file_path_and_stages_remote_image_with_filename(
        cx: &mut TestAppContext,
    ) {
        let bytes = include_bytes!("../../assets/monocode.png").to_vec();
        let local_path = std::env::temp_dir().join(format!(
            "monocode-media-copy-test-{}.png",
            std::process::id()
        ));
        std::fs::write(&local_path, &bytes).unwrap();
        let local_str = local_path.to_string_lossy().into_owned();

        let local_window = cx.update(|cx| {
            let local_str = local_str.clone();
            let bytes = bytes.clone();
            cx.open_window(Default::default(), move |_, cx| {
                cx.new(|cx| {
                    MediaPreview::image(
                        local_str,
                        Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                        64,
                        64,
                        1024,
                        "png",
                        cx,
                    )
                })
            })
            .unwrap()
        });
        cx.run_until_parked();
        local_window
            .update(cx, |preview, _, cx| {
                preview.copy_original(cx);
                assert!(preview.copied);
            })
            .unwrap();
        let local_item = cx.read_from_clipboard().expect("local copy clipboard item");
        match local_item.entries.as_slice() {
            [ClipboardEntry::ExternalPaths(ep)] => {
                assert_eq!(ep.paths(), &[local_path.clone()]);
            }
            other => panic!("expected ExternalPaths for local image, got {:?}", other),
        }

        // Copy Image writes raw image data entry.
        local_window
            .update(cx, |preview, _, cx| preview.copy_image(cx))
            .unwrap();
        let raw_item = cx.read_from_clipboard().expect("copy image item");
        match raw_item.entries.as_slice() {
            [ClipboardEntry::Image(img)] => {
                assert_eq!(img.format, ImageFormat::Png);
                assert_eq!(img.bytes, bytes);
            }
            other => panic!("expected Image entry for copy_image, got {:?}", other),
        }
        let _ = std::fs::remove_file(&local_path);

        // Remote image stages bytes locally with the original filename.
        let remote_window = cx.update(|cx| {
            let bytes = bytes.clone();
            cx.open_window(Default::default(), move |_, cx| {
                cx.new(|cx| {
                    MediaPreview::image(
                        "remote://srv-devbox/data00/home/dev/codex_v1_patrick.png".into(),
                        Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                        1672,
                        941,
                        2400000,
                        "png",
                        cx,
                    )
                })
            })
            .unwrap()
        });
        cx.run_until_parked();
        remote_window
            .update(cx, |preview, _, cx| {
                preview.copy_original(cx);
                assert!(preview.copied);
            })
            .unwrap();
        let remote_item = cx.read_from_clipboard().expect("remote copy clipboard item");
        match remote_item.entries.as_slice() {
            [ClipboardEntry::ExternalPaths(ep)] => {
                let staged = &ep.paths()[0];
                assert_eq!(
                    staged.file_name().and_then(|n| n.to_str()),
                    Some("codex_v1_patrick.png")
                );
                assert_eq!(std::fs::read(staged).unwrap(), bytes);
            }
            other => panic!(
                "expected staged ExternalPaths for remote image, got {:?}",
                other
            ),
        }
    }

    #[test]
    fn clipboard_filename_preserves_matching_extension_and_aligns_mismatches() {
        assert_eq!(
            clipboard_filename(
                Some("remote://srv/work/codex_v1_patrick.png"),
                ImageFormat::Png
            ),
            "codex_v1_patrick.png"
        );
        assert_eq!(
            clipboard_filename(Some("/tmp/photo.jpeg"), ImageFormat::Jpeg),
            "photo.jpeg"
        );
        assert_eq!(
            clipboard_filename(Some("remote://srv/work/photo.avif"), ImageFormat::Tiff),
            "photo.tiff"
        );
        assert_eq!(
            clipboard_filename(
                Some("https://example.com/assets/shot.png?token=abc#v1"),
                ImageFormat::Png
            ),
            "shot.png"
        );
        assert_eq!(clipboard_filename(Some(".."), ImageFormat::Png), "image.png");
    }

    #[gpui::test]
    fn file_editor_copy_action_copies_open_image(cx: &mut TestAppContext) {
        cx.update(crate::file_editor::bind);
        let root = std::env::temp_dir().join(format!(
            "monocode-file-editor-img-copy-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("sample.png");
        let bytes = include_bytes!("../../assets/monocode.png");
        std::fs::write(&path, bytes).unwrap();

        let window = cx.update(|cx| {
            let root_str = root.to_string_lossy().into_owned();
            let path_str = path.to_string_lossy().into_owned();
            cx.open_window(Default::default(), move |_, cx| {
                let project = cx.new(|cx| ProjectGit::new(root_str, cx));
                cx.new(|cx| FileEditor::new(path_str, project, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |view, w, cx| {
                view.set_visible(true, cx);
                w.focus(&view.focus, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        visual.simulate_keystrokes(&format!("{modifier}-c"));
        let item = visual
            .read_from_clipboard()
            .expect("Cmd+C in image FileEditor should write clipboard");
        match item.entries.as_slice() {
            [ClipboardEntry::ExternalPaths(ep)] => {
                assert_eq!(ep.paths(), &[path.clone()]);
            }
            other => panic!("expected ExternalPaths from FileEditor Cmd+C, got {:?}", other),
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
