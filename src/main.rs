#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod cache;
mod catalog;
mod cli;
mod comparison;
mod content;
mod embedding;
mod engine;
mod exact;
mod hamming;
mod helper;
mod job;
mod preview;
mod process;
mod protection;
mod results;
mod settings;
mod video;

use cli::MediaKind;
use eframe::egui::{self, Color32, RichText, TextureHandle, Vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const ACCENT: Color32 = Color32::from_rgb(76, 213, 184);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a.starts_with("--")) {
        if let Err(error) = cli::run(&args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    let initial_folder = args.first().cloned().unwrap_or_default();
    let image = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .expect("embedded application icon is a valid PNG")
        .into_rgba8();
    let icon = egui::IconData {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size([1180.0, 800.0])
            .with_min_inner_size([880.0, 620.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    if let Err(error) = eframe::run_native(
        "Duplicate Finder — Rust",
        options,
        Box::new(move |cc| Ok(Box::new(Finder::new(cc, initial_folder)))),
    ) {
        rfd::MessageDialog::new()
            .set_title("Duplicate Finder")
            .set_description(error.to_string())
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}

fn scan_media(
    root: &Path,
    kind: MediaKind,
    exact: bool,
    threshold: u32,
    context: &job::ScanContext<'_>,
) -> Result<engine::ScanResult, String> {
    let mut result = match (kind, exact) {
        (MediaKind::All, _) => exact::scan_controlled(root, |_| true, context),
        (MediaKind::Videos, true) => exact::scan_controlled(root, video::is_video, context),
        (MediaKind::Images, true) => exact::scan_controlled(root, engine::is_image, context),
        (MediaKind::Videos, false) => video::scan_controlled(root, threshold, context),
        (MediaKind::Images, false) => engine::scan_controlled(root, threshold, context),
    }?;
    result.cache_hits = context
        .cache_hits
        .load(std::sync::atomic::Ordering::Relaxed);
    if let Some(note) = &context.cache_note {
        result.skipped.push(note.clone());
    }
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Task {
    Scan,
    Compare,
    Reference,
    Advanced,
}

enum Output {
    Scan(engine::ScanResult),
    Report(comparison::ComparisonResult),
    Recommended(Vec<PathBuf>),
    Sorted(Vec<PathBuf>),
    Analysis(content::AnalysisResult),
    Capabilities(String, bool),
}

enum Event {
    Progress(job::Progress),
    Finished(Result<Output, String>, Duration),
}

struct Preview {
    texture: Option<TextureHandle>,
    details: String,
    pixels: u64,
    bytes: u64,
}

struct Finder {
    folder: String,
    secondary: String,
    task: Task,
    compare_mode: comparison::ComparisonMode,
    report: Option<comparison::ComparisonResult>,
    hard_links: Vec<Vec<PathBuf>>,
    loaded_exact: bool,
    threshold: u32,
    exact: bool,
    kind: MediaKind,
    groups: Vec<Vec<PathBuf>>,
    current: usize,
    selected: HashSet<PathBuf>,
    previews: HashMap<PathBuf, Preview>,
    receiver: Option<Receiver<Event>>,
    progress: (usize, usize),
    status: String,
    warnings: Vec<String>,
    existing_groups: bool,
    loaded_root: Option<PathBuf>,
    cancel: Option<job::CancelToken>,
    worker: Option<std::thread::JoinHandle<()>>,
    closing: bool,
    result_ready: bool,
    progress_stage: job::Stage,
    excluded_dirs: String,
    excluded_patterns: String,
    excluded_extensions: String,
    protected_dirs: String,
    min_size: u64,
    timeout_secs: u64,
    policy: protection::ProtectionPolicy,
    policy_error: Option<String>,
    preview_service: preview::Service,
    preview_order: std::collections::VecDeque<PathBuf>,
    criterion: usize,
    preferred_folder: String,
    use_cache: bool,
    force_refresh: bool,
    settings_error: Option<String>,
    persist_settings: bool,
    space_estimate: (u64, u64),
    method: String,
    method_filter: String,
    method_category: usize,
    result_filter: String,
    report_status: usize,
    advanced_tolerance: f64,
    analysis: Option<content::AnalysisResult>,
    capabilities: Option<String>,
}

/// egui 0.33 exposes ValuePattern but does not apply SetValue to TextEdit itself.
fn accessible_text(ui: &mut egui::Ui, text: &mut String, salt: &str, hint: &str) -> egui::Response {
    let id = ui.make_persistent_id(salt);
    let replacement = ui
        .is_enabled()
        .then(|| {
            ui.input(|input| {
                input.events.iter().find_map(|event| {
                    if let egui::Event::AccessKitActionRequest(request) = event
                        && request.target == egui::accesskit::NodeId(id.value())
                        && request.action == egui::accesskit::Action::SetValue
                        && let Some(egui::accesskit::ActionData::Value(value)) = &request.data
                        && value.len() <= 32768
                        && !value.contains('\0')
                    {
                        Some(value.to_string())
                    } else {
                        None
                    }
                })
            })
        })
        .flatten();
    if let Some(value) = replacement {
        *text = value;
    }
    ui.add(
        egui::TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .desired_width(250.0),
    )
}

impl Finder {
    fn new(cc: &eframe::CreationContext<'_>, folder: String) -> Self {
        let mut app = Self::from_context(&cc.egui_ctx, folder.clone());
        match settings::load(&settings::home().join("settings.json")) {
            Ok(saved) => {
                if folder.is_empty() {
                    app.folder = saved.folder;
                }
                app.excluded_dirs = saved.excluded_dirs;
                app.excluded_patterns = saved.patterns;
                app.excluded_extensions = saved.extensions;
                app.protected_dirs = saved.protected_dirs;
                app.min_size = saved.min_size;
                app.timeout_secs = saved.timeout_secs.clamp(1, 3600);
                app.preferred_folder = saved.preferred_folder;
                app.criterion = saved.criterion.min(4);
                app.kind = match saved.kind {
                    1 => MediaKind::Videos,
                    2 => MediaKind::All,
                    _ => MediaKind::Images,
                };
                app.threshold = saved.threshold.min(64);
                app.exact = saved.exact;
                app.use_cache = saved.use_cache;
                if content::methods().iter().any(|m| m.id == saved.method) {
                    app.method = saved.method;
                }
            }
            Err(error) => app.settings_error = Some(error),
        }
        app.persist_settings = true;
        app
    }

    fn from_context(ctx: &egui::Context, folder: String) -> Self {
        ctx.set_visuals(egui::Visuals::dark());
        let mut style = (*ctx.style()).clone();
        style.spacing.item_spacing = Vec2::new(10.0, 10.0);
        style.visuals.selection.bg_fill = Color32::from_rgb(29, 102, 91);
        style.visuals.selection.stroke.color = ACCENT;
        ctx.set_style(style);
        Self {
            folder,
            threshold: 5,
            exact: false,
            kind: MediaKind::Images,
            secondary: String::new(),
            task: Task::Scan,
            compare_mode: comparison::ComparisonMode::RelativePath,
            report: None,
            hard_links: Vec::new(),
            loaded_exact: false,
            groups: vec![],
            current: 0,
            selected: HashSet::new(),
            previews: HashMap::new(),
            receiver: None,
            progress: (0, 0),
            status: "Выберите папку для поиска".into(),
            warnings: vec![],
            existing_groups: false,
            loaded_root: None,
            cancel: None,
            worker: None,
            closing: false,
            result_ready: false,
            progress_stage: job::Stage::Inventory,
            excluded_dirs: String::new(),
            excluded_patterns: String::new(),
            excluded_extensions: String::new(),
            protected_dirs: String::new(),
            min_size: 0,
            timeout_secs: 30,
            policy: protection::ProtectionPolicy::default(),
            policy_error: None,
            preview_service: preview::Service::new(),
            preview_order: Default::default(),
            criterion: 0,
            preferred_folder: String::new(),
            use_cache: true,
            force_refresh: false,
            settings_error: None,
            persist_settings: false,
            space_estimate: (0, 0),
            method: "image-oriented".into(),
            method_filter: String::new(),
            method_category: 0,
            result_filter: String::new(),
            report_status: 0,
            advanced_tolerance: 5.0,
            analysis: None,
            capabilities: None,
        }
    }

    fn folder_lines(text: &str) -> Vec<PathBuf> {
        text.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect()
    }

    fn action_policy(&self) -> Result<protection::ProtectionPolicy, String> {
        protection::ProtectionPolicy::new(&Self::folder_lines(&self.protected_dirs))
    }

    fn options(&self) -> Result<job::ScanOptions, String> {
        let mut options = job::ScanOptions {
            excluded_dirs: Self::folder_lines(&self.excluded_dirs),
            patterns: self
                .excluded_patterns
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            extensions: self
                .excluded_extensions
                .split([',', ';', ' ', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            protected_dirs: Self::folder_lines(&self.protected_dirs),
            min_size: self.min_size,
            timeout: Duration::from_secs(self.timeout_secs),
            cache_enabled: self.use_cache,
            force_refresh: self.force_refresh,
            export_path: None,
        };
        options.validate()?;
        Ok(options)
    }

    fn can_modify(&self) -> bool {
        self.result_ready
            && self.receiver.is_none()
            && self.worker.is_none()
            && self.report.is_none()
            && self.analysis.is_none()
            && self.policy_error.is_none()
            && self.settings_error.is_none()
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.worker.is_some() || self.receiver.is_some() {
            return;
        }
        let options = match self.options() {
            Ok(options) => options,
            Err(error) => {
                self.status = error;
                return;
            }
        };
        self.policy = match self.action_policy() {
            Ok(policy) => policy,
            Err(error) => {
                self.status = error;
                return;
            }
        };
        self.policy_error = None;
        let root = PathBuf::from(self.folder.trim());
        if !root.is_dir() {
            self.status = "Укажите существующую папку".into();
            return;
        }
        self.result_ready = false;
        self.groups.clear();
        self.report = None;
        self.analysis = None;
        self.hard_links.clear();
        self.loaded_exact = self.exact || self.kind == MediaKind::All;
        self.reset_selection();
        self.warnings.clear();
        self.current = 0;
        self.existing_groups = false;
        self.loaded_root = Some(root.clone());
        self.progress = (0, 0);
        self.progress_stage = job::Stage::Inventory;
        self.status = "Поиск файлов…".into();
        let threshold = self.threshold;
        let exact = self.exact;
        let kind = self.kind;
        let task = self.task;
        let mode = self.compare_mode;
        let method = self.method.clone();
        let tolerance = if method == "geo-route" {
            self.advanced_tolerance
        } else {
            self.advanced_tolerance / 100.0
        };
        let secondary = PathBuf::from(self.secondary.trim());
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        let ctx = ctx.clone();
        let cancel = job::CancelToken::default();
        self.cancel = Some(cancel.clone());
        self.worker = Some(std::thread::spawn(move || {
            let started = Instant::now();
            let last = std::sync::Mutex::new((None, Instant::now()));
            let progress = |event: job::Progress| {
                let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
                if last.0 != Some(event.stage) || last.1.elapsed() >= Duration::from_millis(50) {
                    last.0 = Some(event.stage);
                    last.1 = Instant::now();
                    let _ = tx.send(Event::Progress(event));
                    ctx.request_repaint();
                }
            };
            let context = job::ScanContext::new(options, cancel, &progress);
            let result = match task {
                Task::Advanced => {
                    content::analyze(&root, &method, tolerance, &context).map(Output::Analysis)
                }
                Task::Scan => scan_media(&root, kind, exact, threshold, &context).map(Output::Scan),
                Task::Compare => comparison::compare_controlled(&root, &secondary, mode, &context)
                    .map(Output::Report),
                Task::Reference => {
                    comparison::find_reference_controlled(&secondary, &root, &context)
                        .map(Output::Report)
                }
            };
            let _ = tx.send(Event::Finished(result, started.elapsed()));
            ctx.request_repaint();
        }));
    }

    fn poll(&mut self) {
        // Join first, then drain events. A worker completing later is handled
        // next frame, so its final event cannot be mistaken for a disconnect.
        let worker_done = self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished());
        let failed = if worker_done {
            self.worker
                .take()
                .is_some_and(|worker| worker.join().is_err())
        } else {
            false
        };
        let mut finished = false;
        if let Some(rx) = &self.receiver {
            while let Ok(event) = rx.try_recv() {
                match event {
                    Event::Progress(event) => {
                        if self
                            .cancel
                            .as_ref()
                            .is_some_and(job::CancelToken::is_cancelled)
                        {
                            continue;
                        }
                        self.progress_stage = event.stage;
                        self.progress = (event.done, event.total);
                        self.status = if event.total == 0 {
                            format!("{}: {}", event.stage.label(), event.done)
                        } else {
                            format!("{}: {} / {}", event.stage.label(), event.done, event.total)
                        };
                    }
                    Event::Finished(result, elapsed) => {
                        finished = true;
                        if self
                            .cancel
                            .as_ref()
                            .is_some_and(job::CancelToken::is_cancelled)
                        {
                            self.status =
                                "Поиск отменён. Незавершённые результаты сброшены.".into();
                            self.result_ready = false;
                            self.groups.clear();
                            self.report = None;
                            self.analysis = None;
                            self.hard_links.clear();
                            continue;
                        }
                        match result {
                            Ok(Output::Scan(result)) => {
                                self.result_ready = true;
                                self.status = format!(
                                    "Проверено: {} · групп: {} · кеш: {} · {:.2} с",
                                    result.scanned,
                                    result.groups.len(),
                                    result.cache_hits,
                                    elapsed.as_secs_f64()
                                );
                                self.hard_links = result.hard_links;
                                self.groups = result.groups;
                                self.warnings = result.skipped;
                            }
                            Ok(Output::Report(mut report)) => {
                                self.result_ready = true;
                                self.status = format!(
                                    "Строк: {} · {:.2} с · только просмотр",
                                    report.rows.len(),
                                    elapsed.as_secs_f64()
                                );
                                self.warnings = std::mem::take(&mut report.skipped);
                                self.report = Some(report);
                            }
                            Ok(Output::Analysis(analysis)) => {
                                self.result_ready = true;
                                self.loaded_exact = false;
                                self.status = format!(
                                    "Проверено: {} · совпадений: {} · кеш: {} · только просмотр",
                                    analysis.scanned,
                                    analysis.matches.len(),
                                    analysis.cache_hits
                                );
                                self.groups = analysis.groups.clone();
                                self.warnings = analysis.skipped.clone();
                                self.analysis = Some(analysis);
                            }
                            Ok(Output::Capabilities(text, ready)) => {
                                self.capabilities = Some(text);
                                self.result_ready = ready;
                                self.status = "Проверка компонентов завершена".into();
                            }
                            Ok(Output::Recommended(paths)) => {
                                self.selected = paths.into_iter().collect();
                                self.result_ready = true;
                                self.status="Отмечены рекомендуемая и защищённые копии для сохранения. Размер сам по себе не гарантирует качество.".into();
                            }
                            Ok(Output::Sorted(paths)) => {
                                if let Some(group) = self.groups.get_mut(self.current) {
                                    *group = paths;
                                }
                                self.result_ready = true;
                                self.status = "Группа отсортирована".into();
                            }
                            Err(error) => self.status = error,
                        }
                    }
                }
            }
        }
        if finished {
            self.receiver = None;
        }
        if worker_done {
            if self
                .cancel
                .as_ref()
                .is_some_and(job::CancelToken::is_cancelled)
            {
                self.receiver = None;
                self.result_ready = false;
                self.groups.clear();
                self.report = None;
                self.analysis = None;
                self.hard_links.clear();
                self.reset_selection();
                self.status = "Поиск отменён. Незавершённые результаты сброшены.".into();
            } else if failed || self.receiver.is_some() {
                self.receiver = None;
                self.result_ready = false;
                self.groups.clear();
                self.report = None;
                self.analysis = None;
                self.hard_links.clear();
                self.status = "Фоновое задание завершилось с ошибкой".into();
            }
            self.cancel = None;
        }
    }

    fn load_groups(&mut self) {
        let root = PathBuf::from(self.folder.trim());
        match engine::load_existing_groups(&root) {
            Ok(groups) => {
                self.report = None;
                self.analysis = None;
                self.hard_links.clear();
                self.result_ready = true;
                self.loaded_exact = false;
                self.groups = groups;
                self.current = 0;
                self.reset_selection();
                self.existing_groups = true;
                self.loaded_root = Some(root);
                self.status = format!("Загружено групп: {}", self.groups.len());
                self.warnings.clear();
            }
            Err(error) => self.status = error,
        }
    }

    fn reset_selection(&mut self) {
        self.selected.clear();
        self.previews.clear();
        self.preview_order.clear();
        self.preview_service.invalidate();
    }

    fn navigate(&mut self, index: usize) {
        if index < self.groups.len() {
            self.current = index;
            self.reset_selection();
        }
    }

    fn refresh_after_action(&mut self) {
        for group in &mut self.groups {
            group.retain(|path| path.is_file());
        }
        if self.existing_groups {
            self.groups.retain(|group| !group.is_empty());
        } else {
            self.groups.retain(|group| group.len() > 1);
        }
        self.current = self.current.min(self.groups.len().saturating_sub(1));
        self.reset_selection();
    }

    fn confirm(description: String) -> bool {
        rfd::MessageDialog::new()
            .set_title("Подтверждение")
            .set_description(description)
            .set_level(rfd::MessageLevel::Warning)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            == rfd::MessageDialogResult::Yes
    }

    fn delete(&mut self) {
        if !self.can_modify() {
            return;
        }
        let policy = match self.action_policy() {
            Ok(policy) => policy,
            Err(error) => {
                self.status = error;
                return;
            }
        };
        let paths: Vec<_> = self
            .groups
            .get(self.current)
            .into_iter()
            .flatten()
            .filter(|p| self.selected.contains(*p))
            .cloned()
            .collect();
        if paths.is_empty() {
            return;
        }
        let list = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if !Self::confirm(format!(
            "Переместить в корзину {} файлов?\n\n{list}",
            paths.len()
        )) {
            return;
        }
        if self.loaded_exact
            && let Some(group) = self.groups.get(self.current)
            && let Err(error) = exact::verify_group(group)
        {
            self.status = error;
            return;
        }
        let group = self.groups.get(self.current).cloned().unwrap_or_default();
        self.status = match actions::delete_from_group(&group, &paths, &policy) {
            Ok(()) => format!("Отправлено в корзину: {}", paths.len()),
            Err(e) => e,
        };
        self.refresh_after_action();
    }

    fn keep(&mut self) {
        if !self.can_modify() {
            return;
        }
        let policy = match self.action_policy() {
            Ok(policy) => policy,
            Err(error) => {
                self.status = error;
                return;
            }
        };
        let Some(group) = self.groups.get(self.current).cloned() else {
            return;
        };
        let selected: Vec<_> = group
            .iter()
            .filter(|p| self.selected.contains(*p))
            .cloned()
            .collect();
        if selected.is_empty() {
            return;
        }
        let restore = if self.existing_groups {
            self.loaded_root.clone()
        } else {
            None
        };
        let message = if restore.is_some() {
            "Выбранные файлы будут возвращены в родительскую папку."
        } else {
            "Выбранные файлы останутся на своих местах."
        };
        if !Self::confirm(format!(
            "{message}\nПереместить остальные {} файлов этой группы в корзину?",
            group.len() - selected.len()
        )) {
            return;
        }
        let old_folder = if self.existing_groups {
            group
                .first()
                .and_then(|p| p.parent())
                .map(Path::to_path_buf)
        } else {
            None
        };
        if self.loaded_exact
            && let Err(error) = exact::verify_group(&group)
        {
            self.status = error;
            return;
        }
        match actions::keep_selected(&group, &selected, restore.as_deref(), &policy) {
            Ok(()) => {
                if let Some(folder) = old_folder
                    && policy.ensure_writable(&folder).is_ok()
                {
                    let _ = std::fs::remove_dir(folder);
                }
                self.groups.remove(self.current);
                self.status = format!("Сохранено файлов: {}", selected.len());
            }
            Err(error) => self.status = error,
        }
        self.refresh_after_action();
    }

    fn preview(&mut self, _ctx: &egui::Context, path: &Path) {
        if self.previews.contains_key(path) {
            self.preview_order.retain(|p| p != path);
            self.preview_order.push_back(path.to_path_buf());
        } else {
            self.preview_service.request(path);
        }
    }

    fn poll_previews(&mut self, ctx: &egui::Context) {
        for item in self.preview_service.poll() {
            while self.previews.len() >= 40 {
                if let Some(old) = self.preview_order.pop_front() {
                    self.previews.remove(&old);
                } else {
                    break;
                }
            }
            let texture = item.rgba.map(|(bytes, w, h)| {
                ctx.load_texture(
                    item.path.to_string_lossy(),
                    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &bytes),
                    Default::default(),
                )
            });
            self.preview_order.push_back(item.path.clone());
            self.previews.insert(
                item.path,
                Preview {
                    texture,
                    details: item.details,
                    pixels: item.pixels,
                    bytes: item.bytes,
                },
            );
        }
        if self.preview_service.busy() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn arrange_group(&mut self, ctx: &egui::Context, sort: bool) {
        if self.worker.is_some()
            || self.receiver.is_some()
            || !self.result_ready
            || self.analysis.is_some()
        {
            return;
        }
        let Some(paths) = self.groups.get(self.current).cloned() else {
            return;
        };
        let criterion = self.current_criterion();
        let preferred = self.preferred_folder.clone();
        let policy = match self.action_policy() {
            Ok(p) => p,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        self.result_ready = false;
        let cancel = job::CancelToken::default();
        self.cancel = Some(cancel.clone());
        let ctx = ctx.clone();
        self.worker = Some(std::thread::spawn(move || {
            let context = job::ScanContext::new(Default::default(), cancel, &|_| {});
            let started = Instant::now();
            let result = (|| -> Result<Output, String> {
                if sort {
                    let mut values = Vec::new();
                    for path in paths {
                        context.check()?;
                        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                        values.push((size, path));
                    }
                    values.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                    Ok(Output::Sorted(values.into_iter().map(|(_, p)| p).collect()))
                } else {
                    let recommended = results::recommend_controlled(
                        &paths,
                        criterion,
                        (!preferred.is_empty()).then(|| Path::new(&preferred)),
                        &context,
                    )?;
                    let mut selected = Vec::new();
                    if let Some(path) = recommended {
                        selected.push(path);
                    }
                    for path in paths {
                        context.check()?;
                        if policy.is_protected(&path)? && !selected.contains(&path) {
                            selected.push(path);
                        }
                    }
                    Ok(Output::Recommended(selected))
                }
            })();
            let _ = tx.send(Event::Finished(result, started.elapsed()));
            ctx.request_repaint();
        }));
    }

    fn check_capabilities(&mut self, ctx: &egui::Context) {
        if self.worker.is_some() || self.receiver.is_some() {
            return;
        }
        let ready = self.result_ready;
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        let cancel = job::CancelToken::default();
        self.cancel = Some(cancel.clone());
        let ctx = ctx.clone();
        self.worker = Some(std::thread::spawn(move || {
            let context = job::ScanContext::new(Default::default(), cancel, &|_| {});
            let started = Instant::now();
            let result = helper::invoke("capabilities", None, None, &context).map(|value| {
                Output::Capabilities(
                    serde_json::to_string_pretty(&value).unwrap_or_default(),
                    ready,
                )
            });
            let _ = tx.send(Event::Finished(result, started.elapsed()));
            ctx.request_repaint();
        }));
    }

    fn current_criterion(&self) -> results::Criterion {
        match self.criterion {
            1 => results::Criterion::Size,
            2 => results::Criterion::PreferredFolder,
            3 => results::Criterion::Oldest,
            4 => results::Criterion::Newest,
            _ => results::Criterion::Resolution,
        }
    }

    fn export_value(&self) -> serde_json::Value {
        if let Some(analysis) = &self.analysis {
            return serde_json::to_value(analysis).unwrap_or_default();
        }
        if let Some(report) = &self.report {
            serde_json::json!({"rows":report.rows.iter().map(|row|serde_json::json!({"left":row.left,"right":row.right,"status":row.status.code()})).collect::<Vec<_>>(),"skipped":self.warnings})
        } else {
            serde_json::json!({"groups":self.groups,"hard_links":self.hard_links,"skipped":self.warnings,"exact":self.loaded_exact})
        }
    }

    fn export(&mut self, csv: bool) {
        if self.settings_error.is_some() {
            self.status = "Восстановите настройки защиты перед сохранением отчёта".into();
            return;
        }
        let extension = if csv { "csv" } else { "json" };
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Отчёт", &[extension])
            .set_file_name(format!("duplicates.{extension}"))
            .save_file()
        {
            let result = self
                .action_policy()
                .and_then(|policy| results::export(&path, &self.export_value(), csv, &policy));
            self.status = match result {
                Ok(()) => format!("Отчёт сохранён: {}", path.display()),
                Err(e) => e,
            };
        }
    }

    fn image_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, path: &Path, width: f32) {
        self.preview(ctx, path);
        let selected = self.selected.contains(path);
        let fill = if selected {
            Color32::from_rgb(24, 55, 51)
        } else {
            Color32::from_rgb(31, 35, 42)
        };
        egui::Frame::new()
            .fill(fill)
            .corner_radius(10)
            .inner_margin(12.0)
            .stroke(egui::Stroke::new(
                if selected { 2.0_f32 } else { 1.0_f32 },
                if selected {
                    ACCENT
                } else {
                    Color32::from_gray(58)
                },
            ))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(width - 26.0);
                    let Some(preview) = self.previews.get(path) else {
                        ui.label("Загрузка превью…");
                        ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                        ui.add_space(230.0);
                        return;
                    };
                    if let Some(texture) = &preview.texture {
                        let response = ui.add(
                            egui::Image::new(texture)
                                .fit_to_exact_size(Vec2::new(width - 26.0, 190.0))
                                .maintain_aspect_ratio(true)
                                .sense(egui::Sense::click()),
                        );
                        if response.clicked() && !self.selected.remove(path) {
                            self.selected.insert(path.to_path_buf());
                        }
                    }
                    if preview.pixels > 0 {
                        ui.label(format!(
                            "{:.1} Мп · {:.1} КБ",
                            preview.pixels as f64 / 1_000_000.0,
                            preview.bytes as f64 / 1024.0
                        ));
                    }
                    if ui
                        .button("Открыть оригинал")
                        .on_hover_text("Открыть в системном приложении")
                        .clicked()
                        && let Err(error) = open::that_detached(path)
                    {
                        self.status = format!("Не удалось открыть файл: {error}");
                    }
                    if let Some(analysis) = &self.analysis
                        && let Some(description) = analysis.descriptions.get(path)
                    {
                        ui.label(description);
                    }
                    if self.policy.is_protected(path).unwrap_or(true) {
                        ui.label(
                            RichText::new("Защищённый файл — сохранять на месте").color(ACCENT),
                        );
                    }
                    let mut checked = self.selected.contains(path);
                    let filename = path.file_name().unwrap_or_default().to_string_lossy();
                    if ui.checkbox(&mut checked, filename.as_ref()).changed() {
                        if checked {
                            self.selected.insert(path.to_path_buf());
                        } else {
                            self.selected.remove(path);
                        }
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(&preview.details)
                                .small()
                                .color(Color32::from_gray(164)),
                        )
                        .wrap(),
                    );
                });
            });
    }
}

impl eframe::App for Finder {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && self.worker.is_some() {
            self.closing = true;
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.poll();
        self.poll_previews(ctx);
        let busy = self.receiver.is_some() || self.worker.is_some();
        if self.closing && !busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        match self.action_policy() {
            Ok(policy) => {
                self.policy = policy;
                self.policy_error = None;
            }
            Err(error) => {
                self.policy_error = Some(error);
            }
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("DUPLICATE FINDER").color(ACCENT));
                ui.label(RichText::new("RUST EDITION").small().color(Color32::GRAY));
            });
            ui.add_space(8.0);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.label(&self.status);
            if busy {
                let (done, total) = self.progress;
                let fraction = if total == 0 {
                    0.0
                } else {
                    done as f32 / total as f32
                };
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .animate(true)
                            .desired_width(300.0),
                    );
                    let cancelling = self
                        .cancel
                        .as_ref()
                        .is_some_and(job::CancelToken::is_cancelled);
                    if ui
                        .add_enabled(
                            !cancelling,
                            egui::Button::new(if cancelling {
                                "Отмена…"
                            } else {
                                "Отменить"
                            }),
                        )
                        .clicked()
                    {
                        if let Some(cancel) = &self.cancel {
                            cancel.cancel();
                        }
                        self.status = "Отмена поиска…".into();
                        self.result_ready = false;
                    }
                });
            }
            ui.add_space(6.0);
        });
        egui::SidePanel::left("controls")
            .exact_width(280.0)
            .resizable(false)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().id_salt("controls_scroll").show(ui, |ui| {
                ui.add_space(16.0);
                ui.heading("Поиск дубликатов");
                let folder_label = ui.label("Папка для поиска");
                ui.add_enabled_ui(!busy, |ui| accessible_text(ui, &mut self.folder, "folder_input", "Папка для поиска").labelled_by(folder_label.id));
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new("Обзор…").min_size(Vec2::new(250.0, 32.0)),
                    )
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new().pick_folder()
                {
                    self.folder = folder.display().to_string();
                }
                ui.add_space(12.0);
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("task").selected_text(match self.task {
                        Task::Scan => "Дубликаты в папке",
                        Task::Compare => "Сравнить две папки",
                        Task::Reference => "Найти копии эталона",
                        Task::Advanced => "Сравнение содержимого",
                    }).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.task, Task::Scan, "Дубликаты в папке");
                        ui.selectable_value(&mut self.task, Task::Compare, "Сравнить две папки");
                        ui.selectable_value(&mut self.task, Task::Reference, "Найти копии эталона");
                        ui.selectable_value(&mut self.task, Task::Advanced, "Сравнение содержимого");
                    });
                    if self.task==Task::Compare || self.task==Task::Reference {
                        ui.label(if self.task == Task::Compare { "Правая папка (слева — папка поиска)" } else { "Эталон (поиск в папке выше)" });
                        ui.add(egui::TextEdit::singleline(&mut self.secondary).desired_width(f32::INFINITY));
                        ui.horizontal(|ui| {
                            if self.task == Task::Reference && ui.button("Файл…").clicked()
                                && let Some(path) = rfd::FileDialog::new().pick_file() {
                                    self.secondary = path.display().to_string();
                                }
                            if ui.button("Папка…").clicked()
                                && let Some(path) = rfd::FileDialog::new().pick_folder() {
                                    self.secondary = path.display().to_string();
                                }
                        });
                        if self.task == Task::Compare {
                            ui.radio_value(&mut self.compare_mode, comparison::ComparisonMode::RelativePath, "По относительным путям");
                            ui.radio_value(&mut self.compare_mode, comparison::ComparisonMode::Content, "По содержимому, любые имена");
                        }
                        ui.label("Точное сравнение любых файлов. Результат — только просмотр.");
                    } else if self.task==Task::Advanced {
                        let category_label = ui.label("Категория");
                        egui::ComboBox::from_id_salt("method_category").selected_text(catalog::CATEGORIES[self.method_category]).show_ui(ui, |ui| {
                            for (index, label) in catalog::CATEGORIES.iter().enumerate() { ui.selectable_value(&mut self.method_category, index, *label); }
                        }).response.labelled_by(category_label.id);
                        let previous_method = self.method.clone();
                        let methods=content::methods();
                        let selected=methods.iter().find(|m|m.id==self.method).map(|m|m.label.as_str()).unwrap_or("Выберите метод");
                        let method_label = ui.label("Способ сравнения");
                        egui::ComboBox::from_id_salt("method").selected_text(selected).width(250.0).show_ui(ui,|ui| {
                            accessible_text(ui, &mut self.method_filter, "method_search", "Поиск: музыка, PDF, audio…");
                            let filter = self.method_filter.to_lowercase();
                            let mut found = false;
                            for item in &methods {
                                if self.method_category != 0 && catalog::category(&item.id) != self.method_category { continue; }
                                if !filter.is_empty() && !format!("{} {} {}", item.label, item.id, item.extensions.join(" ")).to_lowercase().contains(&filter) { continue; }
                                found = true;
                                ui.selectable_value(&mut self.method,item.id.clone(),&item.label);
                            }
                            if !found { ui.label("Нет подходящих методов. Измените запрос."); }
                        }).response.labelled_by(method_label.id);
                        if previous_method != self.method { self.advanced_tolerance = 5.0; }
                        if let Some(item) = methods.iter().find(|item| item.id == self.method) {
                            ui.small(format!("Метод: {}", item.id));
                            ui.collapsing("Форматы и компоненты", |ui| {
                                ui.label(format!("Расширения: {}", item.extensions.join(", ")));
                                ui.label(format!("Компоненты: {}", item.dependencies.join(", ")));
                                ui.small("Поддержка конкретного кодека зависит от установленного декодера.");
                            });
                        }
                        ui.label(if self.method=="geo-route" {"Допуск в метрах"} else {"Допустимое отличие, %"});
                        ui.add(egui::DragValue::new(&mut self.advanced_tolerance).speed(0.1).range(0.0..=if self.method=="geo-route" {10000.0} else {100.0}));
                        ui.label("Совпадения представлений и фрагментов — только просмотр. Смысловое сходство не означает дубликат.");
                    } else {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.kind, MediaKind::Images, "Фото");
                            ui.selectable_value(&mut self.kind, MediaKind::Videos, "Видео");
                            ui.selectable_value(&mut self.kind, MediaKind::All, "Все файлы");
                        });
                        if self.kind == MediaKind::All {
                            ui.label("Точные копии любых расширений");
                        } else {
                            let label = if self.kind == MediaKind::Videos { "Похожие видео" } else { "Похожие фото" };
                            ui.radio_value(&mut self.exact, false, label);
                            ui.radio_value(&mut self.exact, true, "Точные копии");
                            if !self.exact {
                                ui.label(if self.kind == MediaKind::Videos { "Допустимое отличие кадров" } else { "Допустимое отличие хешей" });
                                ui.add(egui::Slider::new(&mut self.threshold, 0..=64).suffix(if self.kind == MediaKind::Videos { " %" } else { " бит" }));
                                ui.label(RichText::new(if self.kind == MediaKind::Videos {
                                    "0 — одинаковые выбранные кадры; длительность проверяется отдельно"
                                } else { "0 — одинаковые хеши\n5 — как в Python-версии" }).small().color(Color32::GRAY));
                            }
                        }
                    }
                });
                egui::CollapsingHeader::new("Исключения и защита").show(ui, |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.label("Исключённые папки (по одной в строке)");
                        ui.add(egui::TextEdit::multiline(&mut self.excluded_dirs).desired_rows(2).desired_width(f32::INFINITY));
                        if ui.button("Исключить папку…").clicked() && let Some(path) = rfd::FileDialog::new().pick_folder() {
                            if !self.excluded_dirs.is_empty() { self.excluded_dirs.push('\n'); }
                            self.excluded_dirs.push_str(&path.display().to_string());
                        }
                        ui.label("Маски файлов, по одной в строке: *.tmp, cache/*");
                        ui.add(egui::TextEdit::multiline(&mut self.excluded_patterns).desired_rows(2).desired_width(f32::INFINITY));
                        ui.label("Исключить расширения (через запятую)");
                        ui.text_edit_singleline(&mut self.excluded_extensions);
                        ui.horizontal(|ui| { ui.label("Минимум байт:"); ui.add(egui::DragValue::new(&mut self.min_size)); });
                        ui.label("Защищённые папки (по одной в строке)");
                        ui.add(egui::TextEdit::multiline(&mut self.protected_dirs).desired_rows(2).desired_width(f32::INFINITY));
                        if ui.button("Защитить папку…").clicked() && let Some(path) = rfd::FileDialog::new().pick_folder() {
                            if !self.protected_dirs.is_empty() { self.protected_dirs.push('\n'); }
                            self.protected_dirs.push_str(&path.display().to_string());
                        }
                        ui.label("Защищённые файлы участвуют в поиске; изменение запрещено.");
                        ui.horizontal(|ui| { ui.label("Таймаут FFmpeg, с:"); ui.add(egui::DragValue::new(&mut self.timeout_secs).range(1..=3600)); });
                    });
                });
                if let Some(error) = &self.policy_error { ui.colored_label(Color32::LIGHT_RED, error); }
                ui.add_enabled_ui(!busy,|ui| {
                    ui.checkbox(&mut self.use_cache,"Использовать SQLite-кеш");
                    if ui.button("Проверить компоненты").clicked(){self.check_capabilities(ctx);}
                    ui.checkbox(&mut self.force_refresh,"Пересчитать признаки заново");
                    if ui.button("Очистить кеш").clicked() {
                        self.status=match cache::clear_default() {Ok(())=>"Кеш очищен".into(),Err(e)=>e};
                    }
                });
                if let Some(error)=self.settings_error.clone() {
                    ui.colored_label(Color32::LIGHT_RED,error);
                    ui.label("Очистка файлов заблокирована до восстановления настроек защиты.");
                    if ui.button("Подтвердить текущие настройки").clicked() {self.settings_error=None;}
                }
                ui.add_space(10.0);
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(RichText::new("Начать поиск / сравнение").color(Color32::BLACK))
                            .fill(ACCENT)
                            .min_size(Vec2::new(250.0, 42.0)),
                    )
                    .clicked()
                {
                    self.start_scan(ctx);
                }
                ui.separator();
                if ui
                    .add_enabled(
                        !busy && self.task == Task::Scan && self.kind == MediaKind::Images,
                        egui::Button::new("Открыть готовые группы")
                            .min_size(Vec2::new(250.0, 34.0)),
                    )
                    .clicked()
                {
                    self.load_groups();
                }
                ui.label(
                    RichText::new("Папки duplicates_group_* из старой версии")
                        .small()
                        .color(Color32::GRAY),
                );
                ui.add_space(16.0);
                ui.separator();
                ui.label(if self.kind == MediaKind::All {
                    "Все расширения, включая файлы без расширения"
                } else if self.kind == MediaKind::Videos {
                    "MP4 · MKV · MOV · AVI · WEBM и другие"
                } else {
                    "JPG · PNG · BMP · GIF · TIFF · WEBP"
                });
                ui.label(
                    RichText::new("Включая вложенные папки.\nОтметьте нужные файлы в группе.")
                        .small()
                        .color(Color32::GRAY),
                );
                ui.add_space(12.0);
                if self.task == Task::Scan && self.kind == MediaKind::Videos && !self.exact {
                    ui.label(RichText::new("Для сравнения кадров нужны ffmpeg и ffprobe.").small());
                }
                if !self.warnings.is_empty() {
                    ui.separator();
                    egui::CollapsingHeader::new(format!("Пропущено: {}", self.warnings.len()))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(160.0)
                                .show(ui, |ui| {
                                    for warning in &self.warnings {
                                        ui.small(warning);
                                    }
                                });
                        });
                }    });
            });
        if let Some(text) = self.capabilities.clone() {
            let mut open = true;
            egui::Window::new("Доступность обработчиков")
                .open(&mut open)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(500.0)
                        .show(ui, |ui| {
                            ui.label(text);
                        });
                });
            if !open {
                self.capabilities = None;
            }
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.result_ready && !busy {
                ui.horizontal(|ui| {
                    if ui.button("Экспорт JSON").clicked() {
                        self.export(false);
                    }
                    if ui.button("Экспорт CSV").clicked() {
                        self.export(true);
                    }
                });
            }
            if self.result_ready {
                ui.horizontal(|ui| {
                    ui.label("Фильтр результатов:");
                    accessible_text(ui, &mut self.result_filter, "result_search", "Имя файла, путь или расширение");
                    if ui.button("Сбросить").clicked() { self.result_filter.clear(); }
                });
                ui.small("Фильтр меняет только показ. Экспорт содержит полный отчёт.");
            }
            let visible = catalog::visible_groups(&self.groups, &self.result_filter);
            if let Some(&first) = visible.first() && !visible.contains(&self.current) { self.navigate(first); }
            if let Some(report) = &self.report {
                ui.heading("Результаты сравнения");
                let statuses = ["Все статусы", "Одинаковые", "Изменённые", "Только с одной стороны", "Ошибки", "Жёсткие ссылки"];
                egui::ComboBox::from_id_salt("report_status").selected_text(statuses[self.report_status]).show_ui(ui, |ui| { for (index,label) in statuses.iter().enumerate() { ui.selectable_value(&mut self.report_status,index,*label); } });
                let filter = self.result_filter.trim().to_lowercase();
                let status_filter = self.report_status;
                let shown: Vec<_> = report.rows.iter().filter(|row| {
                    let status = match status_filter {1=>row.status==comparison::Status::Identical,2=>row.status==comparison::Status::Changed,3=>matches!(row.status,comparison::Status::LeftOnly|comparison::Status::RightOnly),4=>row.status==comparison::Status::Error,5=>row.status==comparison::Status::SameFile,_=>true};
                    status && (filter.is_empty() || row.left.iter().chain(row.right.iter()).any(|path|path.to_string_lossy().to_lowercase().contains(&filter)))
                }).collect();
                ui.label(format!("Показано {} из {} строк", shown.len(), report.rows.len()));
                ui.label("Только просмотр. Эталон и сравниваемые папки не изменяются.");
                if report.rows.is_empty() {
                    ui.label("Совпадений нет или папки пусты.");
                }
                egui::ScrollArea::vertical()
                    .id_salt("report")
                    .show(ui, |ui| {
                        for row in shown {
                            ui.group(|ui| {
                                ui.label(RichText::new(row.status.label()).color(
                                    if row.status == comparison::Status::Error {
                                        Color32::LIGHT_RED
                                    } else {
                                        ACCENT
                                    },
                                ));
                                for (label, path) in [
                                    ("Слева / эталон", &row.left),
                                    ("Справа / коллекция", &row.right),
                                ] {
                                    if let Some(path) = path {
                                        ui.label(format!("{label}: {}", path.display()));
                                    }
                                }
                            });
                        }
                    });
                return;
            }
            if !self.hard_links.is_empty() {
                egui::CollapsingHeader::new(format!(
                    "Жёсткие ссылки: {} групп (один физический файл)",
                    self.hard_links.len()
                ))
                .show(ui, |ui| {
                    ui.label("Эти пути не являются независимыми копиями.");
                    for group in &self.hard_links {
                        ui.separator();
                        for path in group {
                            ui.label(path.display().to_string());
                        }
                    }
                });
            }
            if self.result_ready && !self.groups.is_empty() && visible.is_empty() {
                ui.label("По этому фильтру совпадений нет. Сбросьте или измените запрос.");
                return;
            }
            if let Some(analysis) = &self.analysis {
                ui.colored_label(ACCENT, "Сравнение содержимого — только просмотр");
                if let Some(item) = analysis.matches.get(self.current) {
                    ui.label(&item.evidence.explanation);
                    ui.small(format!("Слева: {}", item.left.display()));
                    ui.small(format!("Справа: {}", item.right.display()));
                    ui.small("Это совпадение выбранного представления. Проверьте оригиналы перед любыми действиями.");
                }
            } else if self.result_ready {
                ui.label(if self.loaded_exact {
                    "Побайтовые копии (размер → BLAKE3 → проверка байтов)"
                } else {
                    "Похожее медиасодержимое; результат требует визуальной проверки"
                });
            }
            ui.add_space(12.0);
            let position = visible.iter().position(|&index| index == self.current).unwrap_or(0);
            ui.horizontal(|ui| {
                ui.heading(if self.groups.is_empty() {
                    "Группы файлов".into()
                } else {
                    format!("Группа {} / {} (всего {})", position + 1, visible.len(), self.groups.len())
                });
                if ui
                    .add_enabled(position > 0 && !busy, egui::Button::new("< Назад"))
                    .clicked()
                {
                    self.navigate(visible[position - 1]);
                }
                if ui
                    .add_enabled(
                        position + 1 < visible.len() && !busy,
                        egui::Button::new("Далее >"),
                    )
                    .clicked()
                {
                    self.navigate(visible[position + 1]);
                }
            });
            ui.separator();
            let group = self.groups.get(self.current).cloned().unwrap_or_default();
            if group.is_empty() {
                ui.add_space(100.0);
                ui.vertical_centered(|ui| {
                    ui.heading(if busy { "Ищем совпадения…" } else if self.result_ready { "Совпадений не найдено" } else { "Здесь появятся найденные группы" });
                    ui.label(if self.result_ready { "Проверьте выбранный метод, допуск и список пропущенных файлов." } else { "Выберите папку слева и запустите поиск." });
                });
                return;
            }
            ui.horizontal(|ui| {
                ui.label(format!(
                    "Файлов: {} · выбрано: {}",
                    group.len(),
                    self.selected.len()
                ));
                if ui.button("Снять выбор").clicked() {
                    self.selected.clear();
                }
                if ui.button("Выбрать остальные").clicked() {
                    self.selected = group
                        .iter()
                        .filter(|p| {
                            !self.selected.contains(*p) && self.policy.ensure_writable(p).is_ok()
                        })
                        .cloned()
                        .collect();
                }
                if ui
                    .add_enabled(self.analysis.is_none(), egui::Button::new("По имени"))
                    .clicked()
                    && let Some(g) = self.groups.get_mut(self.current)
                {
                    g.sort();
                }
                if ui
                    .add_enabled(
                        !busy && self.analysis.is_none(),
                        egui::Button::new("По размеру"),
                    )
                    .clicked()
                {
                    self.arrange_group(ctx, true);
                }
            });
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("keep_criterion")
                    .selected_text(
                        [
                            "Разрешение",
                            "Размер файла",
                            "Предпочитаемая папка",
                            "Старейший",
                            "Новейший",
                        ][self.criterion],
                    )
                    .show_ui(ui, |ui| {
                        for (index, label) in [
                            "Разрешение",
                            "Размер файла",
                            "Предпочитаемая папка",
                            "Старейший",
                            "Новейший",
                        ]
                        .iter()
                        .enumerate()
                        {
                            ui.selectable_value(&mut self.criterion, index, *label);
                        }
                    });
                if ui
                    .add_enabled(
                        !busy && self.analysis.is_none(),
                        egui::Button::new("Рекомендовать копию"),
                    )
                    .clicked()
                {
                    self.arrange_group(ctx, false);
                }
            });
            if self.criterion == 2 {
                ui.horizontal(|ui| {
                    ui.label("Предпочитать:");
                    ui.text_edit_singleline(&mut self.preferred_folder);
                });
            }
            let selected_paths: Vec<_> = self.selected.iter().cloned().collect();
            use std::hash::{Hash, Hasher};
            let key = selected_paths.iter().fold(0_u64, |value, path| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                path.hash(&mut h);
                value ^ h.finish()
            });
            if self.space_estimate.0 != key {
                self.space_estimate = (key, results::releasable_bytes(&selected_paths));
            }
            ui.label(format!(
                "При удалении выбранных: до {:.2} МБ (жёсткие ссылки исключены)",
                self.space_estimate.1 as f64 / 1_048_576.0
            ));
            ui.horizontal(|ui| {
                let enabled = !self.selected.is_empty() && !busy && self.can_modify();
                // Never offer to remove every member: one copy must stay.
                let can_delete = enabled
                    && group.iter().any(|p| !self.selected.contains(p))
                    && self
                        .selected
                        .iter()
                        .all(|p| self.policy.ensure_writable(p).is_ok());
                let can_keep = enabled
                    && group
                        .iter()
                        .filter(|p| !self.selected.contains(*p))
                        .all(|p| self.policy.ensure_writable(p).is_ok())
                    && (!self.existing_groups
                        || (self
                            .selected
                            .iter()
                            .all(|p| self.policy.ensure_writable(p).is_ok())
                            && self
                                .loaded_root
                                .as_ref()
                                .is_some_and(|p| self.policy.ensure_writable(p).is_ok())))
                    && (self.existing_groups || self.selected.len() < group.len());
                if ui
                    .add_enabled(can_keep, egui::Button::new("Оставить выбранные"))
                    .clicked()
                {
                    self.keep();
                }
                if ui
                    .add_enabled(
                        can_delete,
                        egui::Button::new(
                            RichText::new("В корзину").color(Color32::from_rgb(255, 135, 135)),
                        ),
                    )
                    .on_disabled_hover_text(
                        "Нужно выбрать файлы вне защищённых папок и оставить в группе хотя бы один файл",
                    )
                    .clicked()
                {
                    self.delete();
                }
            });
            ui.add_space(6.0);
            // Re-read after an action so removed files are not displayed this frame.
            let group = self.groups.get(self.current).cloned().unwrap_or_default();
            let columns = ((ui.available_width() / 290.0).floor() as usize).clamp(1, 4);
            let width = (ui.available_width() - (columns - 1) as f32 * 12.0) / columns as f32;
            egui::ScrollArea::vertical().show_rows(
                ui,
                350.0,
                group.len().div_ceil(columns),
                |ui, rows| {
                    egui::Grid::new("images")
                        .num_columns(columns)
                        .spacing([12.0, 12.0])
                        .show(ui, |ui| {
                            for (index, path) in group
                                .iter()
                                .enumerate()
                                .take((rows.end * columns).min(group.len()))
                                .skip(rows.start * columns)
                            {
                                ui.push_id(path, |ui| self.image_card(ui, ctx, path, width));
                                if (index + 1) % columns == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                },
            );
        });
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        if self.persist_settings && self.settings_error.is_none() {
            let saved = settings::Settings {
                folder: self.folder.clone(),
                excluded_dirs: self.excluded_dirs.clone(),
                patterns: self.excluded_patterns.clone(),
                extensions: self.excluded_extensions.clone(),
                protected_dirs: self.protected_dirs.clone(),
                min_size: self.min_size,
                timeout_secs: self.timeout_secs,
                preferred_folder: self.preferred_folder.clone(),
                criterion: self.criterion,
                kind: match self.kind {
                    MediaKind::Images => 0,
                    MediaKind::Videos => 1,
                    MediaKind::All => 2,
                },
                threshold: self.threshold,
                exact: self.exact,
                method: self.method.clone(),
                use_cache: self.use_cache,
            };
            if let Err(error) = settings::save(&settings::home().join("settings.json"), &saved) {
                eprintln!("Cannot save settings: {error}");
            }
        }
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    #[test]
    fn accessibility_value_request_updates_only_target_text() {
        let ctx = egui::Context::default();
        let mut target = String::new();
        let mut other = String::new();
        let mut target_id = None;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                target_id = Some(accessible_text(ui, &mut target, "target", "Target").id);
            });
        });
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::SetValue,
                target: egui::accesskit::NodeId(target_id.unwrap().value()),
                data: Some(egui::accesskit::ActionData::Value("new filter".into())),
            },
        ));
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                accessible_text(ui, &mut target, "target", "Target");
                accessible_text(ui, &mut other, "other", "Other");
            });
        });
        assert_eq!(target, "new filter");
        assert!(other.is_empty());
    }
    #[test]
    fn cancellation_after_final_event_but_before_worker_exit_still_discards_results() {
        let mut finder = Finder::from_context(&egui::Context::default(), String::new());
        let cancel = job::CancelToken::default();
        finder.cancel = Some(cancel.clone());
        let (tx, rx) = mpsc::channel();
        finder.receiver = Some(rx);
        let (ready_tx, ready_rx) = mpsc::channel();
        let (exit_tx, exit_rx) = mpsc::channel();
        finder.worker = Some(std::thread::spawn(move || {
            tx.send(Event::Finished(
                Ok(Output::Scan(engine::ScanResult {
                    groups: vec![vec!["a".into(), "b".into()]],
                    ..Default::default()
                })),
                Duration::ZERO,
            ))
            .unwrap();
            ready_tx.send(()).unwrap();
            exit_rx.recv().unwrap();
        }));
        ready_rx.recv().unwrap();
        finder.poll();
        assert!(finder.result_ready);
        cancel.cancel();
        exit_tx.send(()).unwrap();
        while !finder.worker.as_ref().unwrap().is_finished() {
            std::thread::yield_now();
        }
        finder.poll();
        assert!(finder.groups.is_empty());
        assert!(!finder.can_modify());
        assert!(finder.status.contains("отменён"));
    }
    #[test]
    fn late_success_after_cancel_does_not_enable_cleanup_or_publish_groups() {
        let mut finder = Finder::from_context(&egui::Context::default(), String::new());
        let (tx, rx) = mpsc::channel();
        let cancel = job::CancelToken::default();
        cancel.cancel();
        finder.cancel = Some(cancel);
        finder.receiver = Some(rx);
        tx.send(Event::Finished(
            Ok(Output::Scan(engine::ScanResult {
                groups: vec![vec!["a".into(), "b".into()]],
                ..Default::default()
            })),
            Duration::ZERO,
        ))
        .unwrap();
        finder.poll();
        assert!(finder.groups.is_empty());
        assert!(!finder.can_modify());
        assert!(finder.status.contains("отменён"));
    }

    #[test]
    fn completed_worker_event_is_applied_before_worker_state_is_cleared() {
        let mut finder = Finder::from_context(&egui::Context::default(), String::new());
        let (tx, rx) = mpsc::channel();
        finder.receiver = Some(rx);
        finder.worker = Some(std::thread::spawn(move || {
            tx.send(Event::Finished(
                Ok(Output::Scan(engine::ScanResult::default())),
                Duration::ZERO,
            ))
            .unwrap();
        }));
        while !finder.worker.as_ref().unwrap().is_finished() {
            std::thread::yield_now();
        }
        finder.poll();
        assert!(finder.result_ready);
        assert!(finder.worker.is_none());
        assert!(finder.receiver.is_none());
        finder.policy_error = Some("invalid protection setting".into());
        assert!(!finder.can_modify());
    }
}
