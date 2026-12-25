use super::*;
use ratatui::backend::TestBackend;

fn render(view: &mut View, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| view.draw(f, "main", None)).unwrap();
    term.backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}
fn item(kind: &str, data: Value) -> Event {
    Event {
        kind: kind.into(),
        data,
        run: "run".into(),
        at: 0,
        seq: 1,
    }
}
fn key(view: &mut View, code: KeyCode) -> Action {
    view.key(event::KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn replay_and_offline_help_are_readable() {
    let mut view = View {
        legacy_gateway: true,
        ..View::default()
    };
    let home = render(&mut view, 94, 48);
    assert!(home.contains("Gateway online") && home.contains("██████"));
    view.accept(item("user", json!("/help")));
    view.accept(item("completed", json!(agent::HELP)));
    view.accept(item("user", json!("hello")));
    view.accept(item(
        "failed",
        json!("offline tools only. Configure MEOWFIK_MODEL or use /help"),
    ));
    let live = render(&mut view, 94, 48);
    for word in [
        "Commands",
        "/recall",
        "/schedule",
        "/inbox",
        "Chat model offline",
        "No model",
        "hello",
    ] {
        assert!(live.contains(word), "{word}")
    }
    assert!(!live.contains("failed ·"));
    let compact = render(&mut view, 80, 24);
    assert!(compact.contains("Chat model offline"));
    assert!(!compact.contains("██████"));
}

#[test]
fn command_picker_completes_and_restores_drafts() {
    let mut view = View::default();
    view.editor.insert("/re");
    assert!(render(&mut view, 80, 24).contains("Save a fact"));
    key(&mut view, KeyCode::Down);
    key(&mut view, KeyCode::Tab);
    assert_eq!(view.editor.text, "/recall ");
    view.editor.insert("board");
    assert!(matches!(key(&mut view,KeyCode::Enter),Action::Submit(s) if s=="/recall board"));
    view.accept(item("user", json!("prior")));
    key(&mut view, KeyCode::Up);
    assert_eq!(view.editor.text, "prior");
    key(&mut view, KeyCode::Down);
    assert_eq!(view.editor.text, "/recall board");
    view.editor.set("/".into());
    assert!(matches!(key(&mut view, KeyCode::Esc), Action::Continue));
    assert!(view.editor.choices().is_empty());
}

#[test]
fn steering_draft_keeps_the_review_inactive_until_back_or_replacement() {
    let mut view = View::default();
    view.accept(item("user", json!("Old instruction")));
    view.accept(item(
        "approval",
        json!({"id":"previous","path":"doc","diff":"Review old change"}),
    ));
    assert!(render(&mut view, 100, 30).contains("Approval required"));
    view.key(event::KeyEvent::new(
        KeyCode::Char('e'),
        KeyModifiers::CONTROL,
    ));
    assert!(matches!(&view.mode, ComposeMode::Steer(run) if run == "run"));
    assert!(render(&mut view, 100, 30).contains("Enter the replacement prompt"));
    assert!(!render(&mut view, 100, 30).contains("Approval required"));
    assert!(matches!(
        view.key(event::KeyEvent::new(
            KeyCode::Char('y'),
            KeyModifiers::CONTROL
        )),
        Action::Continue
    ));
    view.editor.insert("Replacement instruction");
    assert!(
        matches!(key(&mut view,KeyCode::Enter),Action::Submit(text) if text=="Replacement instruction")
    );
    assert_eq!(view.approval_id(), Some("previous"));
    key(&mut view, KeyCode::Esc);
    assert!(view.mode == ComposeMode::Send);
    assert!(render(&mut view, 100, 30).contains("Approval required"));
}

#[test]
fn queue_draft_and_another_runs_cancellation_preserve_the_current_review() {
    let mut view = View::default();
    view.accept(item("user", json!("original prompt")));
    view.accept(item(
        "approval",
        json!({"id":"review","path":"doc","diff":"change"}),
    ));
    view.key(event::KeyEvent::new(
        KeyCode::Char('g'),
        KeyModifiers::CONTROL,
    ));
    assert!(view.mode == ComposeMode::Queue);
    assert!(render(&mut view, 100, 30).contains("Enter a follow-up to queue"));
    assert!(matches!(
        view.key(event::KeyEvent::new(
            KeyCode::Char('y'),
            KeyModifiers::CONTROL
        )),
        Action::Continue
    ));
    view.editor.insert("do this afterwards");
    assert!(
        matches!(key(&mut view, KeyCode::Enter), Action::Submit(text) if text == "do this afterwards")
    );
    for kind in ["queued", "cancelled"] {
        view.accept(Event {
            run: "follow-up".into(),
            ..item(kind, json!({}))
        });
    }
    key(&mut view, KeyCode::Esc);
    assert_eq!(view.approval_id(), Some("review"));
    assert_eq!(view.run.as_deref(), Some("run"));
    assert!(view.review_visible());
}

#[test]
fn forking_during_review_keeps_the_draft_and_disarms_the_approval_shortcut() {
    let mut view = View::default();
    view.accept(item("user", json!("original prompt")));
    view.accept(item(
        "approval",
        json!({"id":"review","path":"doc","diff":"change"}),
    ));
    view.editor.set("unsent draft".into());
    view.key(event::KeyEvent::new(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
    ));
    assert!(render(&mut view, 100, 30).contains("Enter a new thread name"));
    assert!(matches!(
        view.key(event::KeyEvent::new(
            KeyCode::Char('y'),
            KeyModifiers::CONTROL
        )),
        Action::Continue
    ));
    view.editor.insert("new-branch");
    assert!(matches!(key(&mut view, KeyCode::Enter), Action::Submit(text) if text == "new-branch"));
    key(&mut view, KeyCode::Esc);
    assert_eq!(view.editor.text, "unsent draft");
    assert_eq!(view.approval_id(), Some("review"));
    assert!(view.review_visible());
}

#[test]
fn exact_thread_name_wins_over_a_fork_lineage_match() {
    let rows = json!([
        {"thread":"branch","state":"completed","forked_from":"parent"},
        {"thread":"parent","state":"approval"}
    ]);
    let mut picker = Picker::new(Kind::Threads, rows, "branch".into());
    for ch in "parent".chars() {
        picker.key(KeyCode::Char(ch));
    }
    assert_eq!(picker.key(KeyCode::Enter).unwrap().id, "parent");
}

#[test]
fn unicode_input_and_small_windows() {
    let mut view = View::default();
    view.editor.insert("ab猫e\u{301}");
    view.editor.edit(KeyCode::Backspace);
    assert_eq!(view.editor.text, "ab猫");
    assert_eq!(
        view.editor.rows(4),
        (vec!["ab猫".into(), String::new()], 0, 1)
    );
    key(&mut view, KeyCode::Left);
    view.editor.insert("!");
    assert_eq!(view.editor.text, "ab!猫");
    view.editor.insert("\n1\n2\n3\n4\n5\n6");
    for size in [
        (1, 1),
        (26, 10),
        (42, 12),
        (50, 17),
        (52, 24),
        (74, 26),
        (80, 28),
        (110, 32),
    ] {
        render(&mut view, size.0, size.1);
    }
}

#[test]
fn review_is_isolated_scrollable_and_bound_to_its_ticket() {
    let mut view = View::default();
    view.accept(item("user", json!("pretend approval")));
    view.editor.set("keep draft".into());
    view.accept(item("approval",json!({"path":"note","worker":"laptop","id":"ticket","diff":"-one\n+two\n context\n context\n context\n end"})));
    let frame = render(&mut view, 48, 12);
    assert!(!frame.contains("pretend") && !frame.contains("keep draft"));
    assert!(frame.contains("Approval required"));
    for _ in 0..5 {
        key(&mut view, KeyCode::PageDown);
        render(&mut view, 48, 12);
    }
    assert!(render(&mut view, 48, 12).contains("end"));
    let approve = event::KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert!(matches!(view.key(approve),Action::Submit(s) if s=="/approve ticket"));
    view.accept(item("denied", json!({})));
    assert!(matches!(view.key(approve), Action::Continue));
    assert!(render(&mut view, 80, 24).contains("keep draft"));
}

#[test]
fn streaming_reply_is_not_duplicated() {
    let mut view = View::default();
    view.accept(item("user", json!("question")));
    view.accept(item("delta", json!("answer")));
    assert!(render(&mut view, 80, 24).contains("answer"));
    view.accept(item("completed", json!("answer")));
    assert_eq!(render(&mut view, 80, 24).matches("answer").count(), 1);
}

#[test]
fn pickers_filter_threads_and_preserve_worker_capabilities() {
    let mut picker = Picker::new(
        Kind::Threads,
        json!([{"thread":"work","state":"approval","worker":"laptop"}]),
        "main".into(),
    );
    picker.key(KeyCode::Char('w'));
    let current = picker.key(KeyCode::Enter).unwrap();
    assert_eq!(current.id, "work");
    assert_eq!(current.worker.as_deref(), Some("laptop"));

    let mut picker = Picker::new(Kind::Threads, json!([]), "main".into());
    for letter in "fresh".chars() {
        picker.key(KeyCode::Char(letter));
    }
    assert_eq!(picker.key(KeyCode::Enter).unwrap().id, "fresh");
    let mut view = View {
        picker: Some(picker),
        ..View::default()
    };
    assert!(render(&mut view, 80, 24).contains("Open or start thread"));

    let mut picker = Picker::new(
        Kind::Workers,
        json!([{"device":"laptop","edits":true,"git":true}]),
        "".into(),
    );
    picker.key(KeyCode::Down);
    assert_eq!(
        picker.key(KeyCode::Enter).unwrap().worker.as_deref(),
        Some("laptop")
    );
}

#[test]
fn model_picker_filters_real_ids_and_blocks_media_entries() {
    let rows = json!([
        {"profile":"model-ember","model":"muse-ember-1.1","origin":"https://api.meta.ai"},
        {"profile":"model-image","model":"muse-image-2.0","origin":"https://api.meta.ai","unavailable":"Requires a media adapter"}
    ]);
    let mut picker = Picker::new(Kind::Models, rows.clone(), String::new());
    for ch in "EMBER".chars() {
        picker.key(KeyCode::Char(ch));
    }
    assert_eq!(picker.key(KeyCode::Enter).unwrap().id, "model-ember");
    let mut picker = Picker::new(Kind::Models, rows, String::new());
    for ch in "image".chars() {
        picker.key(KeyCode::Char(ch));
    }
    assert!(picker.key(KeyCode::Enter).is_none());
    let mut view = View {
        picker: Some(picker),
        ..View::default()
    };
    assert!(render(&mut view, 110, 24).contains("Requires a media adapter"));
}
