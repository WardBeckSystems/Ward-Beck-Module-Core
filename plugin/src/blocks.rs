// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The block model of the modules: which processing blocks a device has, which parameters each block holds, and how
//! the signal goes from block to block.
//!
//! Why: the control protocols with an object model (AES70, Audio Engineering Society standard 70, and its OCA, Open
//! Control Architecture) and MIDI (Musical Instrument Digital Interface) 2.0 must show the same structure as the DSP
//! (digital signal processing), not a flat list of parameters. Each module repository says it one time, in its
//! `blocks.json`; the host gives each file to `declare` at the start. The format is described in the workspace tool
//! `tools/block_diagrams.py`, which draws the diagrams from the same files.

use crate::params::Parameter;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Mutex;

/// The numbers in a parameter's path, each under the word before it: "a566/3/bus/1" is {a566: 3, bus: 1}.
pub type Instance = BTreeMap<String, u32>;

/// One block of one device, one for each instance (each input, each bus).
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// "M457/level/m457=2": stable, so that a protocol can make its numbers from it
    pub name: String,
    pub label: String,
    /// "input", "gain", "mute", "filter", "mixer", "output" …
    pub role: String,
    pub instance: Instance,
    /// the paths of the parameters that this block holds
    pub parameters: Vec<String>,
}

/// One device and its blocks (places in `Graph::blocks`).
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub name: String,
    pub title: String,
    /// the plugin of the first parameter that the device holds
    pub module: &'static str,
    pub blocks: Vec<usize>,
}

/// One connection between two blocks (places in `Graph::blocks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Link {
    pub source: usize,
    pub destination: usize,
    /// a side chain or control signal, not audio or data
    pub control: bool,
}

/// The blocks and connections of the devices that have parameters now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Graph {
    pub devices: Vec<Device>,
    pub blocks: Vec<Block>,
    pub links: Vec<Link>,
}

fn declared() -> &'static Mutex<Vec<Value>> {
    static DECLARED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
    &DECLARED
}

/// Takes the text of one `blocks.json`. A text that is not that is logged and left out.
pub fn declare(text: &str) {
    match serde_json::from_str::<Value>(text) {
        Ok(file) if file["format"] == 1 => declared().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(file),
        _ => wbs_log::warn("blocks", "a blocks.json is not of format 1: left out"),
    }
}

/// The graph of the declared files over the parameters that a protocol serves.
pub fn graph<'parameters>(parameters: impl Iterator<Item = &'parameters Parameter>) -> Graph {
    Graph::of(&declared().lock().unwrap_or_else(|poisoned| poisoned.into_inner()), parameters)
}

/// The instance of `path` when it is of the pattern (the path with N for each number).
fn matched(pattern: &str, path: &str) -> Option<Instance> {
    let mut instance = Instance::new();
    let (mut wanted, mut found) = (pattern.split('/'), path.split('/'));
    let mut before = "";
    loop {
        match (wanted.next(), found.next()) {
            (None, None) => return Some(instance),
            (Some("N"), Some(part)) => {
                instance.insert(before.to_string(), part.parse().ok()?);
            }
            (Some(first), Some(second)) if first == second => before = first,
            _ => return None,
        }
    }
}

/// Two instances belong together when each number that both have is the same.
fn belong(first: &Instance, second: &Instance) -> bool {
    first.iter().all(|(word, number)| second.get(word).is_none_or(|other| other == number))
}

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or("").to_string()
}

fn list_of(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// One declared block before it is made one for each instance.
struct Declared<'file> {
    device: String,
    block: &'file Value,
    instances: BTreeMap<Instance, Vec<String>>,
}

impl Graph {
    /// The graph of `files` over `parameters`. A parameter is held by one block only: the first that names it.
    pub fn of<'parameters>(files: &[Value], parameters: impl Iterator<Item = &'parameters Parameter>) -> Graph {
        let mut sorted: Vec<&Parameter> = parameters.collect();
        sorted.sort_by(|first, second| first.path.cmp(&second.path));
        // the parameters by their pattern, so that each file looks up and does not search
        let mut patterns: HashMap<String, Vec<&Parameter>> = HashMap::new();
        for parameter in sorted {
            let pattern: Vec<&str> = parameter.path.split('/').map(|part| if part.parse::<u32>().is_ok() { "N" } else { part }).collect();
            patterns.entry(pattern.join("/")).or_default().push(parameter);
        }
        let mut taken: HashSet<&str> = HashSet::new();
        let mut modules: HashMap<String, &'static str> = HashMap::new();
        let mut titles: Vec<(String, String)> = Vec::new();
        let mut blocks: Vec<Declared> = Vec::new();
        let mut wanted: Vec<(String, String, String, String, bool)> = Vec::new();
        for device in files.iter().flat_map(|file| list_of(&file["devices"])) {
            let name = text_of(&device["device"]);
            if titles.iter().any(|(other, _)| *other == name) {
                continue;
            }
            titles.push((name.clone(), text_of(&device["title"])));
            for block in list_of(&device["blocks"]) {
                let mut instances: BTreeMap<Instance, Vec<String>> = BTreeMap::new();
                for pattern in list_of(&block["parameters"]).iter().filter_map(Value::as_str) {
                    for parameter in patterns.get(pattern).map_or(&[][..], Vec::as_slice) {
                        let Some(instance) = matched(pattern, &parameter.path) else { continue };
                        if taken.insert(&parameter.path) {
                            modules.entry(name.clone()).or_insert(parameter.module);
                            instances.entry(instance).or_default().push(parameter.path.clone());
                        }
                    }
                }
                blocks.push(Declared { device: name.clone(), block, instances });
            }
            for connection in list_of(&device["connections"]) {
                let end = |place: usize| {
                    let text = connection[place].as_str().unwrap_or("");
                    text.rsplit_once(':').map_or((name.clone(), text.to_string()), |(other, block)| (other.to_string(), block.to_string()))
                };
                let (source, destination) = (end(0), end(1));
                wanted.push((source.0, source.1, destination.0, destination.1, connection[2] == "control"));
            }
        }
        let places: HashMap<(String, String), usize> = blocks.iter().enumerate().map(|(place, declared)| ((declared.device.clone(), text_of(&declared.block["id"])), place)).collect();
        let edges: Vec<(usize, usize, bool)> = wanted
            .into_iter()
            .filter_map(|(source_device, source, destination_device, destination, control)| Some((*places.get(&(source_device, source))?, *places.get(&(destination_device, destination))?, control)))
            .collect();
        inherit_instances(&mut blocks, &edges);
        let mut graph = Graph::default();
        let mut made: Vec<Vec<usize>> = vec![Vec::new(); blocks.len()];
        for (name, title) in titles {
            // a device that holds no parameter is not in this Tap
            let Some(module) = modules.get(&name).copied() else { continue };
            let mut device = Device { name: name.clone(), title, module, blocks: Vec::new() };
            for (place, declared) in blocks.iter().enumerate().filter(|(_, declared)| declared.device == name) {
                for (instance, parameters) in &declared.instances {
                    let suffix: String = instance.iter().map(|(word, number)| format!("/{word}={number}")).collect();
                    let numbers: String = instance.values().map(|number| format!(" {number}")).collect();
                    made[place].push(graph.blocks.len());
                    device.blocks.push(graph.blocks.len());
                    graph.blocks.push(Block {
                        name: format!("{name}/{}{suffix}", text_of(&declared.block["id"])),
                        label: format!("{}{numbers}", text_of(&declared.block["label"])),
                        role: text_of(&declared.block["role"]),
                        instance: instance.clone(),
                        parameters: parameters.clone(),
                    });
                }
            }
            graph.devices.push(device);
        }
        let mut seen = HashSet::new();
        for (source, destination, control) in edges {
            for &first in &made[source] {
                for &second in &made[destination] {
                    let link = Link { source: first, destination: second, control };
                    if belong(&graph.blocks[first].instance, &graph.blocks[second].instance) && seen.insert(link) {
                        graph.links.push(link);
                    }
                }
            }
        }
        graph
    }
}

/// A block with no parameter takes the instances of the blocks before it (else after it), when they agree. A mixer is
/// where instances join, so it stays one.
fn inherit_instances(blocks: &mut [Declared], edges: &[(usize, usize, bool)]) {
    let open: Vec<usize> = (0..blocks.len()).filter(|&place| list_of(&blocks[place].block["parameters"]).is_empty() && blocks[place].block["role"] != "mixer").collect();
    for &place in &open {
        blocks[place].instances.clear();
    }
    for upstream in [true, false] {
        for _ in 0..open.len() {
            for &place in &open {
                if !blocks[place].instances.is_empty() {
                    continue;
                }
                let neighbours: BTreeSet<Vec<Instance>> = edges
                    .iter()
                    .filter(|edge| !edge.2 && (if upstream { edge.1 } else { edge.0 }) == place)
                    .map(|edge| blocks[if upstream { edge.0 } else { edge.1 }].instances.keys().cloned().collect::<Vec<_>>())
                    .filter(|keys| !keys.is_empty())
                    .collect();
                if neighbours.len() == 1 {
                    let keys = neighbours.into_iter().next().unwrap_or_default();
                    blocks[place].instances = keys.into_iter().map(|key| (key, Vec::new())).collect();
                }
            }
        }
    }
    for declared in blocks.iter_mut() {
        if declared.instances.is_empty() {
            declared.instances.insert(Instance::new(), Vec::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inputs_keep_their_own_strip_and_join_at_the_mixer() {
        let file = json!({"format": 1, "devices": [{"device": "M457", "title": "Pre-Mixer", "blocks": [
            {"id": "level", "label": "LEVEL", "role": "gain", "parameters": ["premix/m457/N/level"]},
            {"id": "meter", "label": "METER", "role": "meter"},
            {"id": "bus", "label": "BUS", "role": "mixer"},
        ], "connections": [["level", "meter"], ["level", "bus"]]}]});
        let parameters = [1, 2].map(|number| Parameter::boolean("premix", format!("premix/m457/{number}/level"), "LEVEL"));
        let graph = Graph::of(&[file], parameters.iter());
        let names: Vec<&str> = graph.blocks.iter().map(|block| block.name.as_str()).collect();
        assert_eq!(names, ["M457/level/m457=1", "M457/level/m457=2", "M457/meter/m457=1", "M457/meter/m457=2", "M457/bus"]);
        // each input to its own meter, both to the one bus
        assert_eq!(graph.links.len(), 4);
        assert_eq!(graph.devices[0].module, "premix");
    }

    #[test]
    fn a_device_without_parameters_is_left_out() {
        let file = json!({"format": 1, "devices": [{"device": "X", "title": "X", "blocks": [{"id": "a", "label": "A", "role": "gain", "parameters": ["none/level"]}], "connections": []}]});
        assert_eq!(Graph::of(&[file], [].iter()), Graph::default());
    }
}
