//! New databases, filled by the app's migrations and its `seed.ts`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use app_bundle::Bundle;
use app_data::Folder;
use runtime::{
    Answer, DatabaseQuestion, Options, Program, QUEUE_TIME, Queries, Requests, Result, Rules, Terms,
};
use serde::Deserialize;
use serde_json::value::RawValue;
use tempfile::TempDir;

/// Everything in `seed.ts` together.
const TIME: Duration = Duration::from_secs(30);

/// Only there for as long as this is.
pub struct Fresh {
    pub data: Folder,
    _folder: TempDir,
}

#[derive(Deserialize)]
struct Seed {
    endpoints: [Function; 1],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Function {
    has_handler: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Message {
    Db(DatabaseQuestion),
}

impl Fresh {
    fn empty() -> Result<Self> {
        let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
        Ok(Self {
            data: Folder::temporary(folder.path()),
            _folder: folder,
        })
    }

    /// Has no data if the app has no migrations.
    pub async fn new(app: &Bundle, version: &str, seed: Option<&Bundle>) -> Result<Self> {
        let fresh = Self::empty()?;
        fresh
            .data
            .migrate(&runtime::migrations(app)?, version, |_| {})?;
        if let Some(seed) = seed {
            if !fresh.data.has_data() {
                return Err("seed.ts has nothing to fill, because there are no migrations".into());
            }
            run(seed, &fresh.data).await?;
        }
        Ok(fresh)
    }

    pub fn copy(&self) -> Result<Self> {
        let copy = Self::empty()?;
        if self.data.has_data() {
            self.data.copy_to(&copy.data)?;
        }
        Ok(copy)
    }
}

async fn run(seed: &Bundle, data: &Folder) -> Result<()> {
    let queries = Arc::new(Queries::start(None, &[])?);
    queries.switch_to(data)?;
    let answer: Answer = Arc::new(move |caller, text| {
        let queries = queries.clone();
        Box::pin(async move {
            match serde_json::from_str(&text) {
                Ok(Message::Db(question)) => {
                    queries.answer_owner(caller, question, text.len()).await
                }
                Err(_) => runtime::refusal("seed.ts can only use the database"),
            }
        })
    });
    let check = |text: &str| {
        match serde_json::from_str(text) {
        Ok(Seed {
            endpoints: [Function { has_handler: true }],
        }) => Ok(()),
        _ => Err(
            "seed.ts must have a function as its default export: export default defineSeed(async ({ db }) => { ... })".to_string(),
        ),
    }
    };
    let rules = |_: &()| {
        Ok(Rules {
            answer: Some(answer),
            ..Rules::default()
        })
    };
    let ((), program) = Program::start(seed, &Options::small(), check, rules).await?;
    let terms = Terms {
        time: TIME,
        requests: Requests {
            db: true,
            ..Requests::default()
        },
        ..Terms::default()
    };
    let (input, until) = (RawValue::NULL.to_owned(), Instant::now() + QUEUE_TIME);
    let result = program.call("seed.ts", 0, input, terms, None, until).await;
    result.map_err(|failure| format!("seed.ts {failure}"))?;
    Ok(())
}
