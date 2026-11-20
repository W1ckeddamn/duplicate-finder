#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod engine;
mod video;

use eframe::egui::{self, Color32, RichText, TextureHandle, Vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const ACCENT: Color32 = Color32::from_rgb(76, 213, 184);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a.starts_with("--")) {
        if let Err(error) = cli(&args) {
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

fn cli(args: &[String]) -> Result<(), String> {
    let threshold = if let Some(i) = args.iter().position(|a| a == "--threshold") {
        args.get(i + 1)
            .ok_or("Missing threshold")?
            .parse::<u32>()
            .map_err(|e| e.to_string())?
    } else {
        5
    };
    if threshold > 64 {
        return Err("Threshold must be between 0 and 64".into());
    }
    let path = || {
        args.get(1)
            .map(PathBuf::from)
            .ok_or_else(|| "Missing path".to_string())
    };
    match args.first().map(String::as_str) {
        Some("--scan") => {
            let video = args.iter().any(|arg| arg == "--video");
            let exact = args.iter().any(|arg| arg == "--exact");
            let result = scan_media(&path()?, video, exact, threshold, |_, _| {})?;
            println!(
                "{}",
                serde_json::json!({"groups": result.groups, "scanned": result.scanned, "skipped": result.skipped})
            );
        }
        Some("--hash") => println!("{}", engine::hash_image(&path()?)?),
        Some("--group-hashes") => {
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path()?).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let entries = value
                .as_array()
                .ok_or("Expected an array")?
                .iter()
                .map(|item| {
                    let path = item["path"].as_str().ok_or("Missing path")?;
                    let hash = item["hash"].as_str().ok_or("Missing binary hash")?;
                    let hash = u64::from_str_radix(hash, 2).map_err(|e| e.to_string())?;
                    Ok(engine::ImageEntry {
                        path: path.into(),
                        hash,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            println!(
                "{}",
                serde_json::json!(engine::group_entries(&entries, threshold))
            );
        }
        Some("--help") => println!(
            "Duplicate Finder\n  duplicate-finder.exe [folder]\n  --scan FOLDER [--video] [--exact | --threshold 0..64]\n  --hash IMAGE\n  --group-hashes JSON [--threshold 0..64]"
        ),
        _ => return Err("Unknown option; use --help".into()),
    }
    Ok(())
}

fn scan_media(
    root: &Path,
    video_mode: bool,
    exact: bool,
    threshold: u32,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<engine::ScanResult, String> {
    match (video_mode, exact) {
        (true, true) => engine::scan_exact(root, video::is_video, progress),
        (false, true) => engine::scan_exact(root, engine::is_image, progress),
        (true, false) => video::scan(root, threshold, progress),
        (false, false) => engine::scan(root, threshold, progress),
    }
}

enum Event {
    Progress(usize, usize),
    Finished(Result<engine::ScanResult, String>, Duration),
}

struct Preview {
    texture: Option<TextureHandle>,
    details: String,
}

struct Finder {
    folder: String,
    threshold: u32,
    exact: bool,
    video_mode: bool,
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
}

impl Finder {
    fn new(cc: &eframe::CreationContext<'_>, folder: String) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = Vec2::new(10.0, 10.0);
        style.visuals.selection.bg_fill = Color32::from_rgb(29, 102, 91);
        style.visuals.selection.stroke.color = ACCENT;
        cc.egui_ctx.set_style(style);
        Self {
            folder,
            threshold: 5,
            exact: false,
            video_mode: false,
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
        }
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let root = PathBuf::from(self.folder.trim());
        if !root.is_dir() {
            self.status = "Укажите существующую папку".into();
            return;
        }
        self.groups.clear();
        self.reset_selection();
        self.warnings.clear();
        self.current = 0;
        self.existing_groups = false;
        self.loaded_root = Some(root.clone());
        self.progress = (0, 0);
        self.status = "Поиск файлов…".into();
        let threshold = self.threshold;
        let exact = self.exact;
        let video_mode = self.video_mode;
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let progress = |done: usize, total: usize| {
                // Throttle UI messages on large folders.
                if done.is_multiple_of(16) || done == total {
                    let _ = tx.send(Event::Progress(done, total));
                    ctx.request_repaint();
                }
            };
            let result = scan_media(&root, video_mode, exact, threshold, progress);
            let _ = tx.send(Event::Finished(result, started.elapsed()));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let mut finished = false;
        if let Some(rx) = &self.receiver {
            while let Ok(event) = rx.try_recv() {
                match event {
                    Event::Progress(done, total) => {
                        let done = done.max(self.progress.0);
                        self.progress = (done, total);
                        self.status = if done == total {
                            "Сравнение файлов…".into()
                        } else {
                            format!("Обработка файлов: {done} / {total}")
                        };
                    }
                    Event::Finished(result, elapsed) => {
                        finished = true;
                        match result {
                            Ok(result) => {
                                self.status = format!(
                                    "Проверено: {} · групп: {} · {:.2} с",
                                    result.scanned,
                                    result.groups.len(),
                                    elapsed.as_secs_f64()
                                );
                                self.groups = result.groups;
                                self.warnings = result.skipped;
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
    }

    fn load_groups(&mut self) {
        let root = PathBuf::from(self.folder.trim());
        match engine::load_existing_groups(&root) {
            Ok(groups) => {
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
        self.status = match actions::delete_selected(&paths) {
            Ok(()) => format!("Отправлено в корзину: {}", paths.len()),
            Err(e) => e,
        };
        self.refresh_after_action();
    }

    fn keep(&mut self) {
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
        match actions::keep_selected(&group, &selected, restore.as_deref()) {
            Ok(()) => {
                if let Some(folder) = old_folder {
                    let _ = std::fs::remove_dir(folder);
                }
                self.groups.remove(self.current);
                self.status = format!("Сохранено файлов: {}", selected.len());
            }
            Err(error) => self.status = error,
        }
        self.refresh_after_action();
    }

    fn preview(&mut self, ctx: &egui::Context, path: &Path) {
        if self.previews.contains_key(path) {
            return;
        }
        let preview = if video::is_video(path) {
            let size = std::fs::metadata(path)
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            Preview {
                texture: None,
                details: format!(
                    "Видео · {:.1} МБ\n{}",
                    size as f64 / 1_048_576.0,
                    path.display()
                ),
            }
        } else {
            match image::open(path) {
                Ok(image) => {
                    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                    let details = format!(
                        "{} × {} px\n{:?} · {:.1} КБ\n{}",
                        image.width(),
                        image.height(),
                        image.color(),
                        bytes as f64 / 1024.0,
                        path.display()
                    );
                    let rgba = image.thumbnail(480, 360).to_rgba8();
                    let color = egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    );
                    Preview {
                        texture: Some(ctx.load_texture(
                            path.to_string_lossy(),
                            color,
                            Default::default(),
                        )),
                        details,
                    }
                }
                Err(error) => Preview {
                    texture: None,
                    details: error.to_string(),
                },
            }
        };
        self.previews.insert(path.to_path_buf(), preview);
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
                    } else if !video::is_video(path) {
                        ui.label("Не удалось открыть изображение");
                    }
                    if ui
                        .button("Открыть оригинал")
                        .on_hover_text("Открыть в системном приложении")
                        .clicked()
                        && let Err(error) = open::that_detached(path)
                    {
                        self.status = format!("Не удалось открыть файл: {error}");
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
        self.poll();
        let busy = self.receiver.is_some();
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
                ui.add(egui::ProgressBar::new(fraction).animate(true));
            }
            ui.add_space(6.0);
        });
        egui::SidePanel::left("controls")
            .exact_width(280.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(16.0);
                ui.heading("Поиск дубликатов");
                ui.label("Папка для поиска");
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.folder).desired_width(f32::INFINITY),
                );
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
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.video_mode, false, "Фото");
                        ui.selectable_value(&mut self.video_mode, true, "Видео");
                    });
                    let label = if self.video_mode {
                        "Похожие видео"
                    } else {
                        "Похожие фото"
                    };
                    ui.radio_value(&mut self.exact, false, label);
                    ui.radio_value(&mut self.exact, true, "Точные копии");
                });
                if !self.exact {
                    ui.label(if self.video_mode {
                        "Допустимое отличие кадров"
                    } else {
                        "Допустимое отличие хешей"
                    });
                    ui.add_enabled(
                        !busy,
                        egui::Slider::new(&mut self.threshold, 0..=64).suffix(if self.video_mode {
                            " %"
                        } else {
                            " бит"
                        }),
                    );
                    ui.label(
                        RichText::new("0 — одинаковые хеши\n5 — как в Python-версии")
                            .small()
                            .color(Color32::GRAY),
                    );
                }
                ui.add_space(10.0);
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(RichText::new("Найти дубликаты").color(Color32::BLACK))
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
                        !busy && !self.video_mode,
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
                ui.label(if self.video_mode {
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
                if self.video_mode && !self.exact {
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
                }
            });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.heading(if self.groups.is_empty() {
                    "Группы файлов".into()
                } else {
                    format!("Группа {} / {}", self.current + 1, self.groups.len())
                });
                if ui
                    .add_enabled(self.current > 0 && !busy, egui::Button::new("< Назад"))
                    .clicked()
                {
                    self.navigate(self.current - 1);
                }
                if ui
                    .add_enabled(
                        self.current + 1 < self.groups.len() && !busy,
                        egui::Button::new("Далее >"),
                    )
                    .clicked()
                {
                    self.navigate(self.current + 1);
                }
            });
            ui.separator();
            let group = self.groups.get(self.current).cloned().unwrap_or_default();
            if group.is_empty() {
                ui.add_space(100.0);
                ui.vertical_centered(|ui| {
                    ui.heading(if busy {
                        "Ищем совпадения…"
                    } else {
                        "Здесь появятся найденные группы"
                    });
                    ui.label("Выберите папку слева и запустите поиск.");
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
            });
            ui.horizontal(|ui| {
                let enabled = !self.selected.is_empty() && !busy;
                if ui
                    .add_enabled(enabled, egui::Button::new("Оставить выбранные"))
                    .clicked()
                {
                    self.keep();
                }
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(
                            RichText::new("В корзину").color(Color32::from_rgb(255, 135, 135)),
                        ),
                    )
                    .clicked()
                {
                    self.delete();
                }
            });
            ui.add_space(6.0);
            // Re-read after an action so removed files are not displayed this frame.
            let group = self.groups.get(self.current).cloned().unwrap_or_default();
            egui::ScrollArea::vertical().show(ui, |ui| {
                let columns = ((ui.available_width() / 290.0).floor() as usize).clamp(1, 4);
                let width = (ui.available_width() - (columns - 1) as f32 * 12.0) / columns as f32;
                egui::Grid::new("images")
                    .num_columns(columns)
                    .spacing([12.0, 12.0])
                    .show(ui, |ui| {
                        for (index, path) in group.iter().enumerate() {
                            ui.push_id(path, |ui| self.image_card(ui, ctx, path, width));
                            if (index + 1) % columns == 0 {
                                ui.end_row();
                            }
                        }
                    });
            });
        });
    }
}
