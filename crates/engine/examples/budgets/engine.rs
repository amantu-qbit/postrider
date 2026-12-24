//! The process that is measured. It holds the engine and nothing else, so what it needs is what the
//! engine needs.
//!
//! A line on standard input is an order: a number, a method, and its parameters as JSON. The answer is a
//! line on standard output with the number and the time it took. Events are lines, too.

use async_trait::async_trait;
use pr_engine::{Engine, EngineOptions, Host};
use pr_types::Result;
use pr_types::api::{Platform, dispatch};
use serde::Serialize;
use serde_json::json;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::unbounded_channel;
use zeroize::Zeroizing;

/// A keychain that lasts as long as the process. Nothing is ever opened.
#[derive(Default)]
struct Alone(Mutex<Option<Zeroizing<Vec<u8>>>>);

#[async_trait]
impl Host for Alone {
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }
    async fn write_key(&self, key: &[u8]) -> Result<()> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Zeroizing::new(key.to_vec()));
        Ok(())
    }
    async fn delete_key(&self) -> Result<()> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
        Ok(())
    }
    async fn open_url(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn open_file(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

/// `data` is an empty folder, `roots` a file with the certificate authority of the testbed.
pub fn main(data: &Path, roots: &Path) -> Result<(), String> {
    let options = EngineOptions {
        data_dir: data.join("data"),
        opened_dir: data.join("opened"),
        downloads_dir: data.join("downloads"),
        resource_base: "pr-resource://localhost".into(),
        platform: Platform::Linux,
        version: "0.0.0-budgets".into(),
        oauth_clients: Vec::new(),
        extra_roots: std::fs::read(roots).map_err(|e| format!("{}: {e}", roots.display()))?,
    };
    // As in the desktop program.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(16)
        .thread_keep_alive(Duration::from_secs(3))
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(serve(options)).map_err(|e| e.to_string())
}

async fn serve(options: EngineOptions) -> Result<()> {
    let engine = Engine::start(options, Arc::new(Alone::default())).await?;
    let mut events = engine.events();
    tokio::spawn(async move {
        while let Some(event) = events.next().await {
            say(&json!({ "event": event }));
        }
    });
    let (pass, mut orders) = unbounded_channel();
    std::thread::spawn(move || {
        std::io::stdin()
            .lines()
            .map_while(io::Result::ok)
            .try_for_each(|line| pass.send(line))
    });
    while let Some(line) = orders.recv().await {
        let mut parts = line.splitn(3, ' ');
        let (Some(id), Some(method)) = (
            parts.next().and_then(|n| n.parse::<u64>().ok()),
            parts.next(),
        ) else {
            continue;
        };
        if method == "trim" {
            engine.trim();
            say(&json!({ "id": id, "us": 0, "ok": null }));
            continue;
        }
        let (engine, method, params) = (
            engine.clone(),
            method.to_owned(),
            parts.next().unwrap_or("null").to_owned(),
        );
        tokio::spawn(async move {
            let from = Instant::now();
            let answer = dispatch(&engine, &method, &params).await;
            let us = u64::try_from(from.elapsed().as_micros()).unwrap_or(u64::MAX);
            match answer {
                Ok(ok) => say(&json!({ "id": id, "us": us, "ok": ok })),
                Err(error) => say(&json!({ "id": id, "us": us, "error": error })),
            }
        });
    }
    engine.stop().await;
    Ok(())
}

fn say(line: &impl Serialize) {
    if let Ok(line) = serde_json::to_string(line) {
        println!("{line}");
    }
}
