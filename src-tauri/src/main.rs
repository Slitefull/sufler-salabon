#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod call;
mod claude;
mod documents;
mod keys;
mod material;
mod soniox;
mod window;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde::Serialize;
use tauri::{
    Manager, State, WebviewWindow,
    async_runtime::JoinHandle,
    ipc::{Channel, InvokeBody, Request},
};
use tokio::sync::Notify;

use call::{Call, Event};
use claude::Prompter;
use keys::Service;
use material::{Language, Learned, Material};

struct App {
    material_path: PathBuf,
    material: Mutex<Material>,
    /// What went wrong at the start. The window shows it once.
    problem: Mutex<Option<String>>,
    keys: Mutex<Keys>,
    stop_learning: Notify,
    call: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Keys {
    claude: Option<String>,
    soniox: Option<String>,
}

/// Everything the window shows outside a call.
#[derive(Serialize)]
struct View {
    language: Language,
    files: Vec<FileView>,
    answers: Option<Vec<AnswerView>>,
    answers_language: Option<Language>,
    claude_key: bool,
    soniox_key: bool,
    problem: Option<String>,
}

#[derive(Serialize)]
struct FileView {
    name: String,
    chars: usize,
    pictures: usize,
    /// The pictures that Claude couldn't read when it learned.
    unread: usize,
    warning: Option<String>,
}

/// How far the learning is.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Progress {
    Pictures { done: usize, total: usize },
    Answers { count: usize },
}

#[derive(Serialize)]
struct AnswerView {
    question: String,
    text: String,
}

impl App {
    fn view(&self) -> View {
        let material = self.material.lock().unwrap();
        let keys = self.keys.lock().unwrap();
        View {
            language: material.language,
            files: material
                .files
                .iter()
                .map(|file| FileView {
                    name: file.name.clone(),
                    chars: file.full_text().chars().count(),
                    pictures: file.pictures.len(),
                    unread: match material.learned {
                        Some(_) => file.unseen().count(),
                        None => 0,
                    },
                    warning: file.warning.clone(),
                })
                .collect(),
            answers: material.learned.as_ref().map(|learned| {
                let answers = learned.lesson.answers.iter();
                answers
                    .map(|answer| AnswerView {
                        question: answer.question.clone(),
                        text: answer.to_text(),
                    })
                    .collect()
            }),
            answers_language: material.learned.as_ref().map(|learned| learned.language),
            claude_key: keys.claude.is_some(),
            soniox_key: keys.soniox.is_some(),
            problem: self.problem.lock().unwrap().take(),
        }
    }

    /// Changes the material and saves it. If saving fails, nothing changes.
    fn change_material(
        &self,
        change: impl FnOnce(&mut Material) -> Result<(), String>,
    ) -> Result<View, String> {
        let mut material = self.material.lock().unwrap();
        let mut changed = material.clone();
        change(&mut changed)?;
        changed.save(&self.material_path)?;
        *material = changed;
        drop(material);
        Ok(self.view())
    }

    fn claude_key(&self) -> Result<String, String> {
        let key = self.keys.lock().unwrap().claude.clone();
        key.ok_or("Спершу додай ключ Claude.".into())
    }

    fn soniox_key(&self) -> Result<String, String> {
        let key = self.keys.lock().unwrap().soniox.clone();
        key.ok_or("Спершу додай ключ Soniox.".into())
    }
}

#[tauri::command]
fn view(app: State<App>) -> View {
    app.view()
}

#[tauri::command]
fn set_hidden(window: WebviewWindow, hidden: bool) -> Result<(), String> {
    window
        .set_content_protected(hidden)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_language(app: State<App>, language: Language) -> Result<View, String> {
    app.change_material(|material| {
        material.language = language;
        Ok(())
    })
}

/// The body is the file itself, and its name is in a header.
#[tauri::command(async)]
fn add_file(app: State<App>, request: Request) -> Result<View, String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("Файл не передано.".into());
    };
    let name = request
        .headers()
        .get("file-name")
        .and_then(|name| name.to_str().ok())
        .and_then(|name| {
            percent_encoding::percent_decode_str(name)
                .decode_utf8()
                .ok()
        })
        .ok_or("Файл без назви.")?;
    let file = documents::read(&name, bytes)?;
    app.change_material(|material| material.add(file))
}

#[tauri::command]
fn remove_file(app: State<App>, name: String) -> Result<View, String> {
    app.change_material(|material| {
        material.remove(&name);
        Ok(())
    })
}

#[tauri::command]
async fn learn(app: State<'_, App>, progress: Channel<Progress>) -> Result<View, String> {
    let mut material = app.material.lock().unwrap().clone();
    if material.files.is_empty() {
        return Err("Спершу додай файл.".into());
    }
    let client = claude::client(&app.claude_key()?)?;
    let report = |progress_so_far| {
        let _ = progress.send(progress_so_far);
    };
    let work = async {
        let keep = |picture: &str, seen: &str| app.material.lock().unwrap().see(picture, seen);
        let count = |done, total| report(Progress::Pictures { done, total });
        claude::see(&client, &material.files, keep, count).await?;
        material = app.material.lock().unwrap().clone();
        claude::learn(&client, &material, |count| {
            report(Progress::Answers { count })
        })
        .await
    };
    let result = tokio::select! {
        lesson = work => lesson.map(Some),
        () = app.stop_learning.notified() => Ok(None),
    };
    let mut current = app.material.lock().unwrap();
    // What has been paid for stays in use even if the rest failed or it can't be saved.
    if let Ok(Some(lesson)) = &result
        && current.files == material.files
    {
        current.learned = Some(Learned {
            language: material.language,
            lesson: lesson.clone(),
        });
    }
    let saved = current.save(&app.material_path);
    let is_changed = current.files != material.files;
    drop(current);
    if result?.is_some() && is_changed {
        return Err("Файли змінилися під час навчання. Запусти його ще раз.".into());
    }
    saved?;
    Ok(app.view())
}

#[tauri::command]
fn stop_learning(app: State<App>) {
    app.stop_learning.notify_waiters();
}

/// Checks the key with the service and only then saves it.
#[tauri::command]
async fn save_key(app: State<'_, App>, service: Service, key: String) -> Result<View, String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("Встав ключ.".into());
    }
    match service {
        Service::Claude => claude::check_key(&claude::client(&key)?).await?,
        Service::Soniox => soniox::check_key(soniox::URL, &key).await?,
    }
    service.store(&key)?;
    let mut keys = app.keys.lock().unwrap();
    match service {
        Service::Claude => keys.claude = Some(key),
        Service::Soniox => keys.soniox = Some(key),
    }
    drop(keys);
    Ok(app.view())
}

#[tauri::command]
fn start_call(app: State<App>, events: Channel<Event>) -> Result<(), String> {
    let material = app.material.lock().unwrap().clone();
    let lesson = match &material.learned {
        Some(learned) => learned.lesson.clone(),
        None => return Err("Спершу навчи суфлера на матеріалі.".into()),
    };
    let key = app.claude_key()?;
    let clients = [claude::client(&key)?, claude::client(&key)?];
    let call = Call {
        soniox_url: soniox::URL.into(),
        soniox_key: app.soniox_key()?,
        lesson,
        prompter: Arc::new(Prompter::new(clients, &material)),
        report: move |event| {
            let _ = events.send(event);
        },
    };
    let running = tauri::async_runtime::spawn(call.run(audio::Source::open()));
    if let Some(previous) = app.call.lock().unwrap().replace(running) {
        previous.abort();
    }
    Ok(())
}

#[tauri::command]
fn stop_call(app: State<App>) {
    if let Some(running) = app.call.lock().unwrap().take() {
        running.abort();
    }
}

fn main() {
    let builder = tauri::Builder::default();
    // Two copies would write over each other's material. macOS doesn't open a second one.
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }));
    builder
        .setup(|app| {
            let material_path = app.path().app_data_dir()?.join("material.json");
            let (material, problem) = Material::load(&material_path);
            app.manage(App {
                material: Mutex::new(material),
                problem: Mutex::new(problem),
                material_path,
                keys: Mutex::new(Keys {
                    claude: Service::Claude.load(),
                    soniox: Service::Soniox.load(),
                }),
                stop_learning: Notify::new(),
                call: Mutex::default(),
            });
            window::open(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            view,
            set_hidden,
            set_language,
            add_file,
            remove_file,
            learn,
            stop_learning,
            save_key,
            start_call,
            stop_call
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Sufler");
}
