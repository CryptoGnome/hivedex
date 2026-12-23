//! The optional stats standard for NFT `props` (SPEC.md section 5.10), written before the code.

use hivedex_protocol::{nft_stats, MAX_NFT_PROPS_BYTES};
use serde_json::{json, Value};

fn read(props: &str) -> Option<Value> {
    nft_stats(props).map(|s| s.into_iter().map(|(k, v)| json!([k, v])).collect())
}

#[test]
fn a_character_keeps_its_stats_in_the_order_written() {
    assert_eq!(
        read(r#"{"level":12,"hp":340,"crit_chance":2.5,"class":"Mage","shiny":true,"debt":-5}"#),
        Some(json!([["level", 12], ["hp", 340], ["crit_chance", 2.5], ["class", "Mage"], ["shiny", true], ["debt", -5]]))
    );
    assert_eq!(read(r#" { "zeal" : 1, "armor" : 2 } "#), Some(json!([["zeal", 1], ["armor", 2]])));
    assert_eq!(read("{}"), Some(json!([])));
    assert_eq!(read(r#"{"Força":"São João"}"#), Some(json!([["Força", "São João"]])));
}

#[test]
fn thirty_short_stats_fit() {
    let body: Vec<_> = (0..30).map(|i| format!(r#""stat_{i:02}":9999"#)).collect();
    let props = format!("{{{}}}", body.join(","));
    assert!(props.len() <= MAX_NFT_PROPS_BYTES, "{} bytes", props.len());
    assert_eq!(nft_stats(&props).unwrap().len(), 30);
}

#[test]
fn anything_else_is_plain_text_and_never_half_read() {
    let long = "k".repeat(33);
    for props in [
        "", "lvl=3", "12", "null", r#""level""#, r#"["level",12]"#, "{level:12}", r#"{"level":12"#, r#"{"level":12,}"#,
        r#"{"level":12} extra"#, r#"{"level":12}{"hp":1}"#, r#"{"level":012}"#, r#"{"level":NaN}"#,
        // Nested or empty values.
        r#"{"level":null}"#, r#"{"stats":{"hp":1}}"#, r#"{"attributes":[{"trait_type":"Level","value":12}]}"#,
        // The same stat twice: readers would disagree on which one counts.
        r#"{"level":12,"level":99}"#, r#"{"level":12,"\u006cevel":99}"#,
        // Numbers a browser cannot hold exactly.
        r#"{"xp":9007199254740992}"#, r#"{"xp":-9007199254740992}"#, r#"{"xp":1e400}"#, r#"{"xp":1e17}"#,
        // Names, and hidden characters smuggled in as escapes.
        r#"{"":1}"#, &format!(r#"{{"{long}":1}}"#), r#"{"le\u200Bvel":1}"#, r#"{"name":"A\u202EB"}"#, r#"{"name":"A\nB"}"#,
    ] {
        assert_eq!(read(props), None, "{props}");
    }
    assert!(read(r#"{"xp":9007199254740991}"#).is_some());
    assert!(read(&format!(r#"{{"{}":1}}"#, "k".repeat(32))).is_some());
}
