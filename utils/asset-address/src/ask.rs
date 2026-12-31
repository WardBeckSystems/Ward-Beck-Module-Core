// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Asks the asset catalogue of the Tap where the file of an address is now.
//!
//! The catalogue is in another process of the Tap: the call goes through the host. A file that it names is looked at again
//! here before it is used.

use crate::{identity_of, Address};
use serde_json::Value;
use std::path::PathBuf;
use wbs_plugin::Reply;

/// What the catalogue answered.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Found(PathBuf),
    /// It looked everywhere that it knows, or tells which places it could not look at.
    NotFound(String),
    /// It cannot tell now: ask again later.
    Unknown(String),
}

/// Asks where the file of `address` is. It can take minutes when the catalogue looks through many recordings for the first time.
pub fn ask(address: &Address) -> Answer {
    let answer: Value = match wbs_plugin::route_get("/api/catalogue", &format!("address={address}")) {
        None => return Answer::Unknown("the asset catalogue does not run".into()),
        Some(Err(reason)) => return Answer::Unknown(format!("the asset catalogue does not answer: {reason}")),
        Some(Ok(Reply::Json(200, body))) => serde_json::from_slice(&body).unwrap_or_default(),
        Some(Ok(Reply::Json(_, body))) => {
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            return Answer::Unknown(format!("the asset catalogue: {}", body["error"].as_str().unwrap_or("no reason")));
        }
        Some(Ok(_)) => return Answer::Unknown("the asset catalogue does not know addresses".into()),
    };
    let is_it = |path: &PathBuf| identity_of(path).is_some_and(|identity| identity.address == *address && !identity.is_quarantined);
    let files = answer["files"].as_array().into_iter().flatten().filter_map(|file| file["path"].as_str()).map(PathBuf::from);
    if let Some(path) = files.into_iter().find(is_it) {
        return Answer::Found(path);
    }
    match (answer["state"].as_str(), answer["reason"].as_str()) {
        (Some("not found" | "quarantined"), Some(reason)) => Answer::NotFound(reason.into()),
        (Some("not found"), None) => Answer::NotFound(String::new()),
        (_, reason) => Answer::Unknown(reason.unwrap_or("the asset catalogue does not know addresses").into()),
    }
}
