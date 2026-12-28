//! Learning the material and answering questions with Claude.

use anthropic::{ApiErrorKind, Client, Error, types::models::ModelListParams};

use crate::material::{File, Material};

mod learning;
mod pictures;
mod prompt;
mod prompter;
#[cfg(test)]
pub mod tests;

pub use learning::learn;
pub use pictures::see;
pub use prompter::{Prompter, Turn};

/// Learning happens once, so it goes to the stronger model.
const LEARNING_MODEL: &str = "claude-opus-5-6";

pub fn client(key: &str) -> Result<Client, String> {
    Client::new(key).map_err(|e| explain(e.into()))
}

pub async fn check_key(client: &Client) -> Result<(), String> {
    client
        .models()
        .list(ModelListParams::new())
        .await
        .map(|_| ())
        .map_err(|e| explain(e.into()))
}

/// The file name without its extension.
fn title(file: &File) -> &str {
    file.name
        .rsplit_once('.')
        .map_or(&*file.name, |(title, _)| title)
}

fn files(material: &Material) -> String {
    material
        .files
        .iter()
        .map(|file| {
            format!(
                "<file name=\"{}\">\n{}\n</file>",
                file.name,
                file.full_text()
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn explain(error: Error) -> String {
    let (kind, message) = match &error {
        Error::Api(e) => (e.kind(), e.message()),
        Error::Event(e) => (e.kind(), e.message()),
        Error::Timeout(_) => return "Claude не відповів вчасно. Спробуй ще раз.".into(),
        Error::Connection(_) => return "Немає зв'язку з Claude. Перевір інтернет.".into(),
        _ => return format!("Помилка Claude: {error}"),
    };
    let message = message.unwrap_or_default();
    match kind {
        ApiErrorKind::Authentication | ApiErrorKind::PermissionDenied => {
            "Claude не приймає цей ключ.".into()
        }
        ApiErrorKind::PaymentRequired => "На рахунку Claude скінчилися гроші.".into(),
        ApiErrorKind::BadRequest if message.contains("credit balance") => {
            "На рахунку Claude скінчилися гроші.".into()
        }
        ApiErrorKind::BadRequest if message.contains("prompt is too long") => {
            "Матеріал завеликий. Прибери частину файлів.".into()
        }
        ApiErrorKind::RateLimit => "Забагато запитів до Claude. Зачекай хвилину.".into(),
        ApiErrorKind::Overloaded | ApiErrorKind::InternalServerError => {
            "Claude зараз перевантажений. Спробуй ще раз.".into()
        }
        _ => format!("Помилка Claude: {message}"),
    }
}
