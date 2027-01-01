use super::super::tests::fixture;
use super::*;

fn running(enabled: bool) -> Session {
    let mut s = fixture();
    s.initialize();
    s.answer(
        "initialize",
        json!({"supportsLoadedSourcesRequest":enabled,"supportsRestartRequest":true}),
    );
    s.answer("launch", json!({}));
    s.event("initialized", &json!({}));
    assert_eq!(s.state.scripts.pending, enabled);
    s
}
fn source(id: i64, name: &str) -> Value {
    json!({"name":name,"sourceReference":id,"origin":"runtime","path":"script.js","adapterData":{"handle":[id,2]}})
}
fn event(s: &mut Session, reason: &str, item: Value) {
    s.event("loadedSource", &json!({"reason":reason,"source":item}));
}
fn read(s: &mut Session, token: u64, id: i64) -> Value {
    let script = s
        .state
        .scripts
        .items
        .iter()
        .find(|item| item.reference == id)
        .unwrap()
        .clone();
    s.control(Control::Source { token, script });
    assert_eq!(s.state.scripts.loading, Some(id));
    s.take("source")
}
fn reply(s: &Session) -> &ScriptReply {
    assert!(s.state.scripts.loading.is_none());
    s.state.scripts.reply.as_deref().unwrap()
}

#[test]
fn output_only_references_keep_adapter_data_and_expire_on_restart() {
    let mut s = running(false);
    let raw = json!({"name":"dynamic", "sourceReference":81,"adapterData":{"key":3}});
    s.event("output", &json!({"source":raw,"output":"hello\n","line":2}));
    let loc = s.state.console.last().unwrap().source.as_ref().unwrap();
    assert_eq!(loc.path, PathBuf::from("dynamic"));
    let script = loc.script.clone().unwrap();
    s.control(Control::Source {
        token: 9,
        script: script.clone(),
    });
    let request = s.take("source");
    assert_eq!(request["arguments"]["source"], raw);
    s.reply(request, json!({"content":"source"}));
    assert_eq!(reply(&s).content.as_deref(), Ok("source"));
    s.control(Control::Restart);
    assert!(
        s.state
            .console
            .iter()
            .any(|r| r.text == "hello" && r.source.is_none())
    );
    s.answer("restart", json!({}));
    s.control(Control::Source { token: 10, script });
    assert!(reply(&s).content.is_err());
}

#[test]
fn events_after_request_win_over_snapshot_and_revision_tracks_content() {
    let mut s = running(true);
    let first = s.take("loadedSources");
    event(&mut s, "removed", source(2, "gone"));
    event(&mut s, "new", source(3, "same"));
    event(&mut s, "changed", source(1, "changed"));
    s.reply(first,json!({"sources":[source(1,"old"),source(2,"gone"),source(4,"same"),
        {"path":"src/main.rs"},{"path":"src/main.rs"},{"name":"missing"},{"path":"https://invalid"}]}));
    assert_eq!(s.state.scripts.items.len(), 4);
    assert!(
        s.state
            .scripts
            .items
            .iter()
            .any(|s| s.reference == 1 && s.name == "changed")
    );
    assert!(!s.state.scripts.items.iter().any(|s| s.reference == 2));
    let local = s
        .state
        .scripts
        .items
        .iter()
        .find(|s| s.reference == 0)
        .unwrap();
    assert_eq!(local.path, Some(s.launch.root.join("src/main.rs")));
    let revision = s.state.scripts.revision;
    s.control(Control::LoadedSources);
    let stale = s.take("loadedSources");
    s.control(Control::LoadedSources);
    s.reply(stale, json!({"sources":[]}));
    assert!(s.state.scripts.pending);
    s.answer("loadedSources",json!({"sources":[source(4,"same"),source(3,"same"),source(1,"changed"),{"path":"src/main.rs"}]}));
    assert!(!s.state.scripts.pending);
    assert_eq!(s.state.scripts.revision, revision);
    event(&mut s, "removed", json!({"sourceReference":4}));
    assert_eq!(s.state.scripts.revision, revision + 1);
    assert_eq!(s.state.scripts.items.len(), 3);
}

#[test]
fn source_keeps_adapter_metadata_and_newer_read_supersedes_old() {
    let mut s = running(true);
    s.answer(
        "loadedSources",
        json!({"sources":[source(1,"same"),source(2,"same")]}),
    );
    let revision = s.state.scripts.revision;
    let old = read(&mut s, 11, 1);
    let current = read(&mut s, 12, 2);
    assert_eq!(
        current["arguments"],
        json!({"source":source(2,"same"),"sourceReference":2})
    );
    s.reply(old, json!({"content":"stale"}));
    assert!(s.state.scripts.reply.is_none());
    s.reply(
        current,
        json!({"content":"原文\r\n","mimeType":"text/javascript"}),
    );
    assert_eq!(reply(&s).token, 12);
    assert_eq!(reply(&s).reference, 2);
    assert_eq!(reply(&s).content.as_deref(), Ok("原文\r\n"));
    assert_eq!(reply(&s).mime, "text/javascript");
    assert_eq!(s.state.scripts.revision, revision);
    let mut stale = s.state.scripts.items[0].clone();
    stale.name = "untrusted".into();
    s.control(Control::Source {
        token: 13,
        script: stale,
    });
    assert_eq!(reply(&s).token, 13);
    assert!(reply(&s).content.is_err() && s.outbox.is_empty());
}

#[test]
fn changed_metadata_or_removed_source_fails_in_flight_request() {
    let mut s = running(false);
    event(&mut s, "new", source(8, "a"));
    let stale = read(&mut s, 20, 8);
    event(&mut s, "changed", source(8, "b"));
    assert!(reply(&s).content.is_err());
    assert_eq!(reply(&s).token, 20);
    s.reply(stale, json!({"content":"old"}));
    assert!(reply(&s).content.is_err());
    let stale = read(&mut s, 21, 8);
    s.event(
        "capabilities",
        &json!({"capabilities":{"supportsLoadedSourcesRequest":true}}),
    );
    s.answer("loadedSources", json!({"sources":[]}));
    s.reply(stale, json!({"content":"removed"}));
    assert_eq!(reply(&s).token, 21);
    assert!(reply(&s).content.is_err());
    s.control(Control::LoadedSources);
    let req = s.take("loadedSources");
    s.event(
        "capabilities",
        &json!({"capabilities":{"supportsLoadedSourcesRequest":false}}),
    );
    s.reply(req, json!({"sources":[source(1,"ignored")]}));
    assert!(!s.state.scripts.pending && s.state.scripts.items.is_empty());
}

#[test]
fn nameless_frame_can_read_even_if_loaded_sources_is_unsupported() {
    let mut s = running(false);
    s.control(Control::LoadedSources);
    assert!(s.outbox.is_empty() && !s.state.scripts.error.is_empty());
    let raw = json!({"sourceReference":17,"adapterData":{"module":3},"path":"vm://module","origin":"compiled"});
    s.stopped(3);
    s.answer("stackTrace", json!({"stackFrames":[{"id":4,"source":raw}]}));
    s.answer("scopes", json!({"scopes":[]}));
    let frame = &s.state.frames[0];
    assert_eq!(frame.source_reference, 17);
    assert_eq!(frame.path, Some(PathBuf::from("vm://module")));
    let script = Script {
        reference: frame.source_reference,
        name: frame.source_name.clone(),
        origin: frame.origin.clone(),
        path: frame.path.clone(),
    };
    s.control(Control::Source {
        token: 3,
        script: script.clone(),
    });
    let req = s.take("source");
    assert_eq!(req["arguments"]["source"], raw);
    s.reply(req, json!({"content":""}));
    assert_eq!(reply(&s).content.as_deref(), Ok(""));
    s.event("continued", &json!({}));
    s.control(Control::Source { token: 4, script });
    assert!(reply(&s).content.is_err() && s.outbox.is_empty());
}

#[test]
fn restart_clears_catalog_and_invalidates_old_requests_even_for_reused_reference() {
    let mut s = running(true);
    let old_list = s.take("loadedSources");
    event(&mut s, "new", source(1, "old"));
    let old_read = read(&mut s, 1, 1);
    let revision = s.state.scripts.revision;
    s.control(Control::Restart);
    assert!(s.state.scripts.items.is_empty() && reply(&s).content.is_err());
    assert_eq!(s.state.scripts.revision, revision + 1);
    event(&mut s, "new", source(2, "old"));
    s.answer("restart", json!({}));
    s.answer("loadedSources", json!({"sources":[source(1,"new")]}));
    let new = read(&mut s, 2, 1);
    s.reply(old_list, json!({"sources":[source(1,"old")]}));
    s.reply(old_read, json!({"content":"old"}));
    assert_eq!(s.state.scripts.items[0].name, "new");
    assert!(s.state.scripts.reply.is_none());
    s.reply(new, json!({"content":"new"}));
    assert_eq!(reply(&s).content.as_deref(), Ok("new"));
}

#[test]
fn failures_and_timeouts_are_local_and_late_replies_do_not_overwrite_errors() {
    let mut s = running(true);
    let info = s.state.info.clone();
    let list = s.take("loadedSources");
    event(&mut s, "new", source(1, "ok"));
    let req = read(&mut s, 4, 1);
    for p in s.pending.values_mut() {
        match p {
            Pending::Scripts(t) => *t -= TIMEOUT,
            Pending::Source(read) => read.since -= TIMEOUT,
            _ => {}
        }
    }
    assert!(s.tick());
    assert!(s.state.scripts.error.contains("timed out"));
    assert!(
        reply(&s)
            .content
            .as_ref()
            .unwrap_err()
            .contains("timed out")
    );
    s.reply(list, json!({"sources":[]}));
    s.reply(req, json!({"content":"stale"}));
    let req = read(&mut s, 5, 1);
    s.receive(json!({"type":"response","command":"source","request_seq":req["seq"],"success":false,"message":"denied"})).unwrap();
    assert!(reply(&s).content.as_ref().unwrap_err().contains("denied"));
    for body in [
        json!({}),
        json!({"content":"a\0b"}),
        json!({"content":"x".repeat(CONTENT_LIMIT+1)}),
    ] {
        let req = read(&mut s, 6, 1);
        s.reply(req, body);
        assert!(reply(&s).content.is_err());
    }
    assert_eq!(s.state.info, info);
}

#[test]
fn metadata_and_entry_count_are_bounded() {
    let mut s = running(true);
    let mut rows: Vec<_> = (1..=ITEM_LIMIT + 1)
        .map(|i| source(i as i64, "row"))
        .collect();
    rows.insert(
        0,
        json!({"sourceReference":9000,"adapterData":"x".repeat(SOURCE_LIMIT)}),
    );
    s.answer("loadedSources", json!({"sources":rows}));
    assert_eq!(s.state.scripts.items.len(), ITEM_LIMIT);
    assert!(!s.state.scripts.error.is_empty());
    assert!(
        !s.state
            .scripts
            .items
            .iter()
            .any(|item| item.reference == 9000)
    );
}
