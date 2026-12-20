//! A loaded bundle with workers ready to run its handlers: an app's endpoints,
//! or in development its tests.

use std::time::Instant;

use app_bundle::Bundle;
use serde_json::value::RawValue;

use crate::env::Env;
use crate::load::Loaded;
use crate::log::{self, Level};
pub use crate::pool::Passed;
use crate::pool::{Options, Pool, Refused, Rules, Terms};
use crate::positions::Positions;
use crate::queue::Permit;
use crate::text::printable;
use crate::wire::Outcome;
use crate::{Result, load};

pub struct Program {
    positions: Positions,
    pool: Pool,
    env: Env,
}

/// Why a call gave no result.
pub enum Failure {
    Busy,
    /// Its worker was killed or crashed.
    Stopped,
    Time,
    Memory,
    /// What app code threw, with positions in the developer's files.
    Error(String),
    /// The code of an error that the endpoint should have declared. This is the
    /// worker's word, so look it up.
    Declared(String),
    /// What is wrong with the result.
    Output(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(f, "was refused: too many calls are waiting"),
            Self::Stopped => write!(f, "was cut off: its worker was stopped during the call"),
            Self::Time => write!(f, "was stopped: it took too long"),
            Self::Memory => write!(f, "was stopped: it used too much memory"),
            Self::Error(error) => write!(f, "failed: {error}"),
            Self::Declared(code) => write!(f, "ended with the error {code:?}"),
            Self::Output(problem) => f.write_str(problem),
        }
    }
}

impl Program {
    /// `check` gets what the bundle declares, as JSON, before any worker starts.
    /// `rules` gets what `check` made of it.
    pub async fn start<T>(
        bundle: &Bundle,
        options: &Options,
        check: impl FnOnce(&str) -> Result<T>,
        rules: impl FnOnce(&T) -> Result<Rules>,
    ) -> Result<(T, Self)> {
        let Loaded {
            description,
            snapshot,
        } = load::load(bundle).await?;
        let checked = check(&description)?;
        let rules = rules(&checked)?;
        let program = Self {
            env: rules.env.clone(),
            pool: Pool::start(snapshot, options, rules).await?,
            positions: Positions::new(bundle),
        };
        Ok((checked, program))
    }

    pub fn env(&self) -> &Env {
        &self.env
    }

    /// Whether a worker can take calls, or soon can.
    pub async fn is_ready(&self) -> bool {
        self.pool.is_ready().await
    }

    /// Runs one handler, and prints what it logs under `name`. Waits for its turn
    /// until `until`.
    pub async fn call(
        &self,
        name: &str,
        handler: usize,
        passed: impl Into<Passed>,
        terms: Terms,
        permit: Option<Permit>,
        until: Instant,
    ) -> std::result::Result<Box<RawValue>, Failure> {
        let call = self
            .pool
            .call(handler as u32, passed.into(), terms, permit, until);
        let reply = match call.await {
            Ok(reply) => reply,
            Err(Refused::Busy) => return Err(Failure::Busy),
            Err(Refused::Stopped) => return Err(Failure::Stopped),
        };
        let translate = |text: &str| {
            let text = self.env.hide(text);
            printable(&self.positions.translate(&text))
        };
        crate::request::note(|facts| {
            facts.memory = Some(reply.memory);
            facts.tracked.extend(reply.tracked);
        });
        for (level, line) in reply.logs {
            let level = Level::from_number(level.try_into().unwrap_or(u8::MAX));
            if log::shows(level) {
                log::add_from(level, Some(name), &translate(&line));
            }
        }
        if reply.logs_dropped > 0 {
            let dropped = format!("{} more log lines were dropped", reply.logs_dropped);
            log::add_from(Level::Warn, Some(name), &dropped);
        }
        match reply.outcome {
            Outcome::Done(output) => Ok(output),
            Outcome::Failed(error) => Err(Failure::Error(translate(&error))),
            Outcome::Declared(code) => Err(Failure::Declared(code)),
            Outcome::Time => Err(Failure::Time),
            Outcome::Memory => Err(Failure::Memory),
        }
    }
}
