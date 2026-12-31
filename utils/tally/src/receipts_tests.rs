// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The tests of receipts.rs. Most of them use a book of their own with times of their own, so they do not wait.

use super::*;

const LAMP: &str = "tally/lamp/3/colour";

/// Gives a receiver that follows `paths`.
fn receiver(name: &str, can: Proof, paths: &[&str]) -> Receiver {
    Receiver { name: name.into(), label: name.to_uppercase(), can, paths: paths.iter().map(|path| path.to_string()).collect() }
}

/// Gives a receipt of `receiver` for the lamp tally with `value`.
fn receipt(receiver: &str, value: &str, origin_timestamp: Option<String>) -> Receipt {
    Receipt { path: LAMP.into(), receiver: receiver.into(), value: json!(value), origin_timestamp, proof: Proof::Shown }
}

/// Gives a book with two lamps on the lamp tally, which is "off" since time 90.
fn two_lamps() -> Book {
    let mut book = Book::default();
    let values = HashMap::from([(LAMP.to_string(), (json!("off"), 90.0))]);
    assert_eq!(book.set_receivers("lamps", &[receiver("lamp-1", Proof::Shown, &[LAMP]), receiver("lamp-2", Proof::Shown, &[LAMP])], &values, 100.0), 2);
    book
}

/// Lets both lamps of `two_lamps` confirm the "off" that the tally had when they came.
fn both_confirm_off(book: &mut Book) {
    assert!(book.confirm(&receipt("lamp-1", "off", None), 100.2) && book.confirm(&receipt("lamp-2", "off", None), 100.2));
}

/// Gives the published value of one receipt tally from a list of `publish`.
fn published(list: &[Published], path: &str) -> Option<bool> {
    list.iter().find(|(published_path, _, _)| published_path == path).map(|(_, _, value)| *value)
}

#[test]
fn two_lamps_one_dead_only_the_dead_one_is_not_received() {
    let mut book = two_lamps();
    // New receivers start at false, also for the whole.
    let first = book.publish(100.1);
    assert_eq!((published(&first, &receiver_path(LAMP, "lamp-1")), published(&first, &receiver_path(LAMP, "lamp-2")), published(&first, &whole_path(LAMP))), (Some(false), Some(false), Some(false)));
    assert_eq!(book.state(LAMP, 100.1), "waiting");
    both_confirm_off(&mut book);
    assert_eq!(book.publish(100.3).len(), 3, "both lamps and the whole go to true");
    book.changed(LAMP, &json!("red"), 200.0);
    assert!(book.confirm(&receipt("lamp-1", "red", None), 200.2));
    let soon = book.publish(200.5);
    assert!(soon.is_empty(), "during the wait each receipt keeps its value: a healthy change makes no message: {soon:?}");
    assert_eq!(book.state(LAMP, 200.5), "waiting");
    // The wait ends: the dead lamp is not received, the good one is, and "received by all" goes off.
    let late = book.publish(201.1);
    assert_eq!((published(&late, &receiver_path(LAMP, "lamp-1")), published(&late, &receiver_path(LAMP, "lamp-2")), published(&late, &whole_path(LAMP))), (None, Some(false), Some(false)));
    assert!(book.publish(201.5).is_empty(), "false stays false: no extra message");
    assert_eq!(book.state(LAMP, 201.1), "not_received");
    let report = book.report(Some(LAMP), 201.1);
    assert_eq!(report["tallies"][0]["state"], "not_received");
    assert_eq!((&report["tallies"][0]["receivers"][0]["state"], &report["tallies"][0]["receivers"][1]["state"]), (&json!("received"), &json!("not_received")));
    assert_eq!(report["tallies"][0]["receivers"][0]["proof"], "shown");
    assert_eq!(report["faults"].as_array().unwrap().len(), 1, "one dead lamp is one fault");
    assert_eq!((&report["faults"][0]["receiver"], &report["faults"][0]["label"], &report["faults"][0]["count"], &report["faults"][0]["path"]), (&json!("lamp-2"), &json!("LAMP-2"), &json!(1), &json!(LAMP)));
    // The dead lamp answers at last: all received.
    assert!(book.confirm(&receipt("lamp-2", "red", None), 205.0));
    let healed = book.publish(205.0);
    assert_eq!((published(&healed, &receiver_path(LAMP, "lamp-2")), published(&healed, &whole_path(LAMP))), (Some(true), Some(true)));
    assert_eq!(book.state(LAMP, 205.0), "received");
    assert!(book.faults(205.0).is_empty());
}

#[test]
fn a_receipt_for_an_old_value_or_an_old_change_does_not_count() {
    let mut book = two_lamps();
    both_confirm_off(&mut book);
    book.changed(LAMP, &json!("red"), 200.0);
    book.changed(LAMP, &json!("off"), 200.3);
    assert!(!book.confirm(&receipt("lamp-1", "red", None), 200.4), "red is not the last value");
    let report = book.report(Some(LAMP), 200.4);
    assert_eq!((&report["tallies"][0]["receivers"][0]["value"], &report["tallies"][0]["receivers"][0]["state"]), (&json!("red"), &json!("waiting")), "what the lamp said is kept");
    book.changed(LAMP, &json!("red"), 200.6);
    assert!(!book.confirm(&receipt("lamp-1", "red", Some(tai(200.0))), 200.7), "the receipt is for the first red, not for this one");
    assert!(book.confirm(&receipt("lamp-1", "red", Some(tai(200.6))), 200.8));
    assert!(!book.confirm(&receipt("lamp-9", "red", None), 200.8), "a receiver that is not known");
    let mut other = receipt("lamp-1", "red", None);
    other.path = "tally/lamp/4/colour".into();
    assert!(!book.confirm(&other, 200.8), "a tally that the receiver does not follow");
}

#[test]
fn a_tally_that_blinks_cannot_hide_a_dead_lamp() {
    let mut book = two_lamps();
    book.publish(100.0);
    // A change each 0.4 seconds, never confirmed: the wait runs from the oldest one.
    for step in 0..5 {
        book.changed(LAMP, &json!(if step % 2 == 0 { "red" } else { "off" }), 200.0 + 0.4 * f64::from(step));
    }
    assert_eq!(book.state(LAMP, 201.7), "not_received");
    // A confirmed change starts the wait again.
    assert!(book.confirm(&receipt("lamp-1", "red", None), 201.7));
    book.changed(LAMP, &json!("off"), 202.0);
    assert_eq!(book.report(Some(LAMP), 202.5)["tallies"][0]["receivers"][0]["state"], "waiting");
}

#[test]
fn a_receipt_never_gets_a_receipt_and_a_sender_only_is_shown_as_cannot() {
    let mut book = Book::default();
    let values = HashMap::new();
    let follows = [LAMP, "tally/lamp/3/colour/received", "tally/lamp/3/colour/received/lamp-1", ""];
    assert_eq!(book.set_receivers("lamps", &[receiver("lamp-1", Proof::Shown, &follows), receiver("tsl-1", Proof::Sent, &[LAMP, "tsl/1/2/left"])], &values, 100.0), 2);
    assert_eq!(book.receivers_of("lamps")[0].paths, [LAMP], "the paths of receipts are refused");
    book.changed(LAMP, &json!("red"), 200.0);
    book.changed("tsl/1/2/left", &json!(true), 200.0);
    book.changed(&receiver_path(LAMP, "lamp-1"), &json!(true), 200.0);
    let list = book.publish(202.0);
    assert!(list.iter().all(|(path, _, _)| !is_receipt_path(path.trim_end_matches("/received").rsplit_once("/received/").map_or(path.trim_end_matches("/received"), |(base, _)| base))), "{list:?}");
    assert_eq!(list.len(), 2, "the lamp and the whole; the sender only gets no receipt tally: {list:?}");
    assert_eq!(book.state("tsl/1/2/left", 202.0), "cannot");
    assert!(!book.confirm(&Receipt { path: LAMP.into(), receiver: "tsl-1".into(), value: json!("red"), origin_timestamp: None, proof: Proof::Shown }, 202.0), "a sender only cannot confirm");
    assert_eq!(book.state("tally/nobody", 202.0), "none");
    // The sender only does not hold back "received by all".
    assert!(book.confirm(&receipt("lamp-1", "red", None), 203.0));
    assert_eq!(book.state(LAMP, 203.0), "received");
    assert!(is_receipt_path("a/received") && is_receipt_path("a/received/b") && !is_receipt_path("a/received-by"));
}

#[test]
fn a_lost_receiver_stays_until_it_answers_or_is_removed_and_a_leaver_goes() {
    let mut book = two_lamps();
    book.changed(LAMP, &json!("red"), 200.0);
    assert!(book.confirm(&receipt("lamp-1", "red", None), 200.1) && book.confirm(&receipt("lamp-2", "red", None), 200.1));
    book.publish(200.2);
    assert!(book.lost("lamp-2") && !book.lost("lamp-9"));
    assert_eq!(book.state(LAMP, 200.3), "not_received", "a lost receiver is not received at once");
    assert_eq!(book.faults(200.3)[0]["lost"], true);
    let list = book.publish(200.3);
    assert_eq!((published(&list, &receiver_path(LAMP, "lamp-2")), published(&list, &whole_path(LAMP))), (Some(false), Some(false)));
    // Declared again by its owner, it is still lost: only its own answer brings it back.
    book.set_receivers("lamps", &[receiver("lamp-1", Proof::Shown, &[LAMP]), receiver("lamp-2", Proof::Shown, &[LAMP])], &HashMap::new(), 200.35);
    assert_eq!(book.state(LAMP, 200.35), "not_received");
    // It comes back with a good receipt.
    assert!(book.confirm(&receipt("lamp-2", "red", None), 200.4));
    assert_eq!(book.state(LAMP, 200.4), "received");
    book.publish(200.4);
    // REMOVE: the receiver goes, its receipt tally goes to false, the whole is received by who is left.
    assert!(book.remove("lamp-2") && !book.remove("lamp-2"));
    let list = book.publish(200.5);
    assert_eq!(published(&list, &receiver_path(LAMP, "lamp-2")), Some(false));
    assert_eq!(book.state(LAMP, 200.5), "received");
    // The owner declares an empty list: it left properly, nobody follows.
    assert_eq!(book.set_receivers("lamps", &[], &HashMap::new(), 201.0), 0);
    assert!(!book.followed());
    assert_eq!(book.state(LAMP, 201.0), "none");
    assert!(book.report(None, 201.0)["tallies"].as_array().unwrap().is_empty());
}

#[test]
fn a_name_belongs_to_its_first_owner_and_the_wait_has_a_range() {
    let mut book = two_lamps();
    assert_eq!(book.set_receivers("screens", &[receiver("lamp-1", Proof::Shown, &["other"]), receiver("screen/1", Proof::Shown, &["other"])], &HashMap::new(), 100.0), 0);
    assert_eq!(book.receivers_of("lamps").len(), 2);
    // Declared again by its owner: the answers stay.
    both_confirm_off(&mut book);
    book.changed(LAMP, &json!("red"), 200.0);
    assert!(book.confirm(&receipt("lamp-1", "red", None), 200.1));
    book.set_receivers("lamps", &[receiver("lamp-1", Proof::Shown, &[LAMP]), receiver("lamp-2", Proof::Shown, &[LAMP])], &HashMap::new(), 200.2);
    assert_eq!(book.report(Some(LAMP), 200.3)["tallies"][0]["receivers"][0]["state"], "received");
    assert_eq!((book.wait_seconds(), book.set_wait_seconds(0.2), book.set_wait_seconds(99.0), book.set_wait_seconds(f64::NAN), book.set_wait_seconds(2.0)), (1.0, 1.0, 30.0, 30.0, 2.0));
    assert_eq!(book.state(LAMP, 201.5), "waiting", "with a wait of 2 seconds the second lamp still waits");
    assert_eq!(book.state(LAMP, 202.1), "not_received");
}

#[test]
fn at_most_the_maximum_of_receipt_tallies_is_made() {
    let mut book = Book::default();
    let paths: Vec<String> = (0..PATHS_MAXIMUM).map(|number| format!("many/{number}")).collect();
    let path_list: Vec<&str> = paths.iter().map(String::as_str).collect();
    let receivers: Vec<Receiver> = (0..9).map(|number| receiver(&format!("screen-{number}"), Proof::Taken, &path_list)).collect();
    assert_eq!(book.set_receivers("screens", &receivers, &HashMap::new(), 100.0), 9);
    assert_eq!(book.publish(100.0).len(), RECEIPT_TALLIES_MAXIMUM, "9 receivers × 512 tallies and 512 wholes are more than the maximum");
    assert_eq!(book.report(None, 100.0)["tallies"].as_array().unwrap().len(), PATHS_MAXIMUM, "the report still has them all");
}

#[test]
fn the_json_of_a_receiver_and_a_receipt_reads_back() {
    let lamp = receiver("lamp-1", Proof::Shown, &[LAMP]);
    assert_eq!(Receiver::from_json(&lamp.json()), Some(lamp));
    assert_eq!(Receiver::from_json(&json!({"name": "tsl"})), Some(Receiver { name: "tsl".into(), label: "tsl".into(), can: Proof::Sent, paths: vec![] }));
    assert_eq!(Receiver::from_json(&json!({"label": "no name"})), None);
    let shown = receipt("lamp-1", "red", Some("38:500000000".into()));
    assert_eq!(Receipt::from_json(&shown.json()), Some(shown));
    assert_eq!(Receipt::from_json(&json!({"path": LAMP, "receiver": "lamp-1", "value": true})).map(|receipt| receipt.proof), Some(Proof::Taken));
    assert_eq!(Receipt::from_json(&json!({"path": LAMP, "receiver": "lamp-1"})), None);
    assert!(Proof::Sent < Proof::Taken && Proof::Taken < Proof::Shown);
    // A whole number that comes back as a decimal, and a level that went out in hundredths, are the same value.
    assert!(same_value(&json!(3), &json!(3.0)) && same_value(&json!(-6.537), &json!(-6.54)) && !same_value(&json!(-6.5), &json!(-6.4)));
    assert!(same_value(&json!("red"), &json!("red")) && !same_value(&json!("red"), &json!("off")) && !same_value(&json!(true), &json!(1)));
}

/// The whole way through the one store of the process: `set` tells the book, a receipt sets the receipt tallies, and
/// the receipt tallies make no receipts of their own.
#[test]
fn the_store_tells_the_book_and_the_receipts_are_tallies() {
    let path = "receipts-test/lamp/colour";
    assert!(crate::set(path, "TEST LAMP", "TEST", json!("off"), "tap"));
    assert_eq!(call("set_receivers", &json!({"owner": "receipts-test", "receivers": [{"name": "receipts-test-lamp", "label": "DOOR", "can": "shown", "paths": [path, whole_path(path)]}]})), json!(1));
    assert!(crate::set(path, "TEST LAMP", "TEST", json!("red"), "tap"));
    assert_eq!(receipts(Some(path))["tallies"][0]["value"], "red");
    assert_eq!(receipts(Some(path))["tallies"][0]["state"], "waiting");
    assert_eq!(call("confirm", &json!({"path": path, "receiver": "receipts-test-lamp", "value": "off", "proof": "shown"})), json!(false));
    assert_eq!(call("confirm", &json!({"path": path, "receiver": "receipts-test-lamp", "value": "red", "proof": "shown"})), json!(true));
    assert_eq!(crate::value(&receiver_path(path, "receipts-test-lamp")), Some(json!(true)));
    assert_eq!(crate::value(&whole_path(path)), Some(json!(true)));
    let stored = crate::all().into_iter().find(|tally| tally.path == whole_path(path)).unwrap();
    assert_eq!((stored.group.as_str(), stored.label.as_str()), ("TEST", "receipts-test/lamp/colour · RECEIVED BY ALL"), "a receipt tally has the group of its tally");
    assert_eq!((base_path(&whole_path(path)), base_path(&receiver_path(path, "lamp")), base_path(path)), (Some(path), Some(path), None));
    assert_eq!(receipts(Some(&whole_path(path)))["tallies"].as_array().unwrap().len(), 0, "a receipt has no receivers");
    assert_eq!(call("receivers_of", &json!("receipts-test"))[0]["paths"], json!([path]));
    assert_eq!(call("confirm_many", &json!([{"path": path, "receiver": "receipts-test-lamp", "value": "red"}, {"path": path, "receiver": "nobody", "value": "red"}])), json!(1));
    assert_eq!(call("lost", &json!("receipts-test-lamp")), json!(true));
    assert_eq!(crate::value(&whole_path(path)), Some(json!(false)));
    assert_eq!(call("remove", &json!("receipts-test-lamp")), json!(true));
    assert_eq!(call("receipts", &json!({"path": path}))["tallies"].as_array().unwrap().len(), 0);
    assert_eq!(call("no such method", &Value::Null), Value::Null);
}
