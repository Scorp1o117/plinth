use super::*;
use serde_json::json;

fn models() -> Vec<host::ModelRow> {
    vec![
        host::ModelRow {
            id: "演示/模型 v2".into(),
            input_modalities: Some(vec!["text".into(), "image".into()]),
        },
        host::ModelRow {
            id: "cloud/model".into(),
            input_modalities: None,
        },
    ]
}

#[test]
fn stdio_mode_is_explicit_and_has_no_extra_arguments() {
    assert!(is_stdio_mode(&["--mcp-stdio".to_string()]));
    for args in [
        vec![],
        vec!["--remove-cli-path".to_string()],
        vec!["--mcp-stdio".to_string(), "extra".to_string()],
        vec!["--mcp-stdio=1".to_string()],
    ] {
        assert!(!is_stdio_mode(&args), "{args:?}");
    }
}

#[test]
fn prompt_names_tool_arguments_models_and_capabilities() {
    let call = build_prompt(PromptKind::Call, &models()).expect("bounded prompt");
    assert!(call.contains("请求 / Request: tools/call"));
    assert!(call.contains("工具 / Tool: plinth_list_models"));
    assert!(call.contains("参数 / Arguments: {}"));
    assert!(call.contains("演示/模型 v2 — text, image"));
    assert!(call.contains("cloud/model — 能力未知 / capabilities unknown"));
    assert!(!call.contains("PRIVATE"));
    assert!(!call.ends_with('\r') && !call.ends_with('\n'), "no trailing line break for Windows EDIT end check");

    let list = build_prompt(PromptKind::List, &[]).expect("empty prompt");
    assert!(list.contains("请求 / Request: tools/list"));
    assert!(list.contains("（无模型名 / no model names）"));
    assert!(!list.ends_with('\r') && !list.ends_with('\n'));

    let huge = host::ModelRow {
        id: "x".repeat(MAX_PROMPT_UNITS),
        input_modalities: None,
    };
    assert!(build_prompt(PromptKind::Call, &[huge]).is_err());
    let nul = host::ModelRow {
        id: "x\0y".into(),
        input_modalities: None,
    };
    assert!(build_prompt(PromptKind::Call, &[nul]).is_err());
}

#[test]
fn request_id_accepts_only_strings_and_safe_integers() {
    assert_eq!(request_id(&json!("c1")), Some(RequestId::Text("c1".into())));
    assert_eq!(request_id(&json!(7)), Some(RequestId::Number(7)));
    assert_eq!(request_id(&json!(7.0)), Some(RequestId::Number(7)));
    assert_eq!(request_id(&json!(9_007_199_254_740_991_i64)), Some(RequestId::Number(9_007_199_254_740_991)));
    assert_eq!(request_id(&json!(9_007_199_254_740_992_i64)), None);
    assert_eq!(request_id(&json!({ "id": 1 })), None);
    assert_eq!(request_id(&json!(null)), None);
    assert_eq!(request_id(&json!(1.5)), None);
    assert_eq!(request_id(&json!(true)), None);
    assert_eq!(request_id(&json!(["id"])), None);
}

#[test]
fn active_duplicate_id_is_rejected_without_disturbing_cancel_and_is_reusable_after_finish() {
    use std::sync::atomic::Ordering;

    let control = Control::default();
    let id = RequestId::Text("active-id".into());
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let original = control.begin(&id);
    assert!(!original.load(Ordering::SeqCst));

    // While the first request is active, a duplicate id must be rejected under
    // the same lock and must not create a pending entry or touch its flag.
    assert!(matches!(control.queue(&id), Admission::Duplicate));
    assert!(!original.load(Ordering::SeqCst));
    assert!(!control.state.lock().unwrap().pending.contains_key(&id));

    // The original cancellation path still works after the duplicate was rejected.
    control.cancel(&id);
    assert!(original.load(Ordering::SeqCst));
    assert!(matches!(control.queue(&id), Admission::Duplicate));
    control.finish(&id, &original);

    // After completion the same id is reusable and receives a fresh uncancelled
    // flag; the earlier cancel must not leak into the new generation.
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let fresh = control.begin(&id);
    assert!(!fresh.load(Ordering::SeqCst));
    assert!(!std::sync::Arc::ptr_eq(&original, &fresh));
    control.cancel(&id);
    assert!(fresh.load(Ordering::SeqCst));
    control.finish(&id, &fresh);
}

#[test]
fn active_duplicate_rejection_leaves_other_pending_requests_intact() {
    use std::sync::atomic::Ordering;

    let control = Control::default();
    let active = RequestId::Text("active-id".into());
    let other = RequestId::Number(42);
    assert!(matches!(control.queue(&other), Admission::Admitted));
    assert!(matches!(control.queue(&active), Admission::Admitted));
    let active_flag = control.begin(&active);

    assert!(matches!(control.queue(&active), Admission::Duplicate));
    assert!(!control.state.lock().unwrap().pending[&other].load(Ordering::SeqCst));
    assert!(!active_flag.load(Ordering::SeqCst));

    control.cancel(&active);
    assert!(active_flag.load(Ordering::SeqCst));
    assert!(!control.state.lock().unwrap().pending[&other].load(Ordering::SeqCst));
    control.cancel(&other);
    assert!(control.state.lock().unwrap().pending[&other].load(Ordering::SeqCst));
    control.finish(&active, &active_flag);
    let other_flag = control.begin(&other);
    assert!(other_flag.load(Ordering::SeqCst));
    control.finish(&other, &other_flag);
}

#[test]
fn cancellation_at_full_pending_queue_still_applies_and_admission_is_bounded() {
    let control = Control::default();
    for index in 0..MAX_PENDING_REQUESTS {
        assert!(matches!(
            control.queue(&RequestId::Number(index as i64)),
            Admission::Admitted
        ));
    }
    assert!(matches!(
        control.queue(&RequestId::Number(9999)),
        Admission::Full
    ));
    let admitted = RequestId::Number(7);
    assert!(matches!(control.queue(&admitted), Admission::Duplicate));
    control.cancel(&admitted);
    let flag = control.begin(&admitted);
    assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    control.finish(&admitted, &flag);

    let fresh = RequestId::Number(8);
    let flag = control.begin(&fresh);
    assert!(!flag.load(std::sync::atomic::Ordering::SeqCst));
    control.cancel(&fresh);
    assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    control.finish(&fresh, &flag);
}

#[test]
fn stale_finish_and_stale_cancel_cannot_affect_reused_request() {
    use std::sync::atomic::Ordering;

    let control = Control::default();
    let id = RequestId::Text("reused".into());
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let first = control.begin(&id);
    control.finish(&id, &first);

    // A stale cancel for the completed id is a no-op before the new request.
    control.cancel(&id);
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let second = control.begin(&id);
    assert!(!second.load(Ordering::SeqCst));
    assert!(!std::sync::Arc::ptr_eq(&first, &second));

    // A delayed old finish with the old token must not clear the new active slot.
    control.finish(&id, &first);
    assert!(control.state.lock().unwrap().active.is_some());
    control.cancel(&id);
    assert!(second.load(Ordering::SeqCst));
    assert!(!first.load(Ordering::SeqCst));
    control.finish(&id, &second);
    assert!(control.state.lock().unwrap().active.is_none());
}

#[test]
fn cancel_before_write_does_not_write_response() {
    use std::io::{self, Write};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    struct CaptureWrite {
        written: Arc<Mutex<Option<Vec<u8>>>>,
    }

    impl Write for CaptureWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut w = self.written.lock().unwrap();
            *w = Some(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let control = Arc::new(Control::default());
    let id = RequestId::Text("cancel-before-write".into());
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let token = control.begin(&id);
    assert!(!token.load(Ordering::SeqCst));

    // Cancel before publish_response: the response must not be written.
    control.cancel(&id);
    assert!(token.load(Ordering::SeqCst));

    let written = Arc::new(Mutex::new(None));
    let writer: Box<dyn Write + Send> = Box::new(CaptureWrite { written: written.clone() });
    let output = Arc::new(Mutex::new(writer));

    publish_response(
        control.as_ref(),
        &id,
        &token,
        &output,
        &json!({ "jsonrpc": "2.0", "id": "cancel-before-write", "result": {} }),
    );

    // Response must not have been written because the token was cancelled.
    assert!(
        written.lock().unwrap().is_none(),
        "cancel before write must not write response"
    );
    // Active slot must still be retired.
    assert!(control.state.lock().unwrap().active.is_none());
}

#[test]
fn response_publication_retires_before_writer_observes_same_id_reuse() {
    use std::io::{self, Write};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    struct Probe {
        control: Arc<Control>,
        id: RequestId,
        seen: Arc<Mutex<Option<bool>>>,
    }

    impl Write for Probe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut seen = self.seen.lock().unwrap();
            if seen.is_none() {
                *seen = Some(matches!(self.control.queue(&self.id), Admission::Admitted));
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let control = Arc::new(Control::default());
    let id = RequestId::Text("publish-reuse".into());
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let token = control.begin(&id);
    assert!(!token.load(Ordering::SeqCst));
    let seen = Arc::new(Mutex::new(None));
    let writer: Box<dyn Write + Send> = Box::new(Probe {
        control: control.clone(),
        id: id.clone(),
        seen: seen.clone(),
    });
    let output = Arc::new(Mutex::new(writer));

    publish_response(
        control.as_ref(),
        &id,
        &token,
        &output,
        &json!({ "jsonrpc": "2.0", "id": "publish-reuse", "result": {} }),
    );
    // The request is retired before the writer observes the response bytes, so
    // a same-id request arriving mid-write is admitted (not rejected as active
    // duplicate).
    assert_eq!(
        *seen.lock().unwrap(),
        Some(true),
        "a same-id request arriving while the response is written must be admitted"
    );
    assert!(control.state.lock().unwrap().active.is_none());
    assert!(control.state.lock().unwrap().pending.remove(&id).is_some());
}

#[test]
fn cancel_or_close_while_waiting_for_output_lock_suppresses_response() {
    use std::io::{self, Write};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    struct Capture {
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    for close_instead_of_cancel in [false, true] {
        let control = Arc::new(Control::default());
        let id = RequestId::Text("output-lock-held".into());
        assert!(matches!(control.queue(&id), Admission::Admitted));
        let token = control.begin(&id);
        assert!(!token.load(Ordering::SeqCst));
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let writer: Box<dyn Write + Send> = Box::new(Capture { bytes: bytes.clone() });
        let output = Arc::new(Mutex::new(writer));

        // Hold the output lock: publish_response must wait before retiring
        // active or writing the response.
        let guard = output.lock().unwrap();
        let worker = {
            let control = control.clone();
            let id = id.clone();
            let token = token.clone();
            let output = output.clone();
            std::thread::spawn(move || {
                publish_response(
                    control.as_ref(),
                    &id,
                    &token,
                    &output,
                    &json!({ "jsonrpc": "2.0", "id": "output-lock-held", "result": {} }),
                );
            })
        };

        // While the output lock is occupied and writing has not started,
        // cancel/close still reaches the active token and same-id enqueue is
        // still rejected as a duplicate.
        if close_instead_of_cancel {
            control.close();
        } else {
            control.cancel(&id);
        }
        assert!(token.load(Ordering::SeqCst));
        assert!(matches!(control.queue(&id), Admission::Duplicate));
        assert!(bytes.lock().unwrap().is_empty());

        drop(guard);
        worker.join().expect("publish worker");
        assert!(
            bytes.lock().unwrap().is_empty(),
            "cancel/close while waiting for the output lock must suppress the response"
        );
        assert!(control.state.lock().unwrap().active.is_none());
        assert!(!control.state.lock().unwrap().pending.contains_key(&id));
        if !close_instead_of_cancel {
            // After suppression the id is reusable and gets a fresh flag; the
            // old cancel must not leak into the new request.
            assert!(matches!(control.queue(&id), Admission::Admitted));
            let fresh = control.begin(&id);
            assert!(!fresh.load(Ordering::SeqCst));
            assert!(!Arc::ptr_eq(&token, &fresh));
            control.finish(&id, &fresh);
        }
    }
}

#[test]
fn same_id_enqueue_while_waiting_for_output_lock_is_duplicate_then_reusable_after_publish() {
    use std::io::{self, Write};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    struct Capture {
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let control = Arc::new(Control::default());
    let id = RequestId::Text("output-lock-reuse".into());
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let token = control.begin(&id);
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let writer: Box<dyn Write + Send> = Box::new(Capture { bytes: bytes.clone() });
    let output = Arc::new(Mutex::new(writer));

    let guard = output.lock().unwrap();
    let worker = {
        let control = control.clone();
        let id = id.clone();
        let token = token.clone();
        let output = output.clone();
        std::thread::spawn(move || {
            publish_response(
                control.as_ref(),
                &id,
                &token,
                &output,
                &json!({ "jsonrpc": "2.0", "id": "output-lock-reuse", "result": {} }),
            );
        })
    };

    // The response has not started writing while the output lock is held, so
    // the original request is still truly active and duplicate admission is
    // rejected.
    assert!(matches!(control.queue(&id), Admission::Duplicate));
    drop(guard);
    worker.join().expect("publish worker");

    assert!(!bytes.lock().unwrap().is_empty());
    assert!(control.state.lock().unwrap().active.is_none());
    // Observing the published response guarantees the id is reusable.
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let fresh = control.begin(&id);
    assert!(!fresh.load(Ordering::SeqCst));
    assert!(!Arc::ptr_eq(&token, &fresh));
    control.finish(&id, &fresh);
}

#[test]
fn cancel_during_first_write_is_after_linearization_and_does_not_poison_reuse() {
    use std::io::{self, Write};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    struct CancelOnWrite {
        control: Arc<Control>,
        id: RequestId,
        token: Arc<AtomicBool>,
        bytes: Arc<Mutex<Vec<u8>>>,
        fired: Arc<Mutex<bool>>,
    }

    impl Write for CancelOnWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut fired = self.fired.lock().unwrap();
            if !*fired {
                *fired = true;
                // A cancellation arriving at/after the first non-revocable
                // write is past the linearization point: retirement already
                // happened, so this targets no active request.
                assert!(!self.token.load(Ordering::SeqCst));
                self.control.cancel(&self.id);
                assert!(!self.token.load(Ordering::SeqCst));
            }
            drop(fired);
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let control = Arc::new(Control::default());
    let id = RequestId::Text("cancel-during-write".into());
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let token = control.begin(&id);
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let fired = Arc::new(Mutex::new(false));
    let writer: Box<dyn Write + Send> = Box::new(CancelOnWrite {
        control: control.clone(),
        id: id.clone(),
        token: token.clone(),
        bytes: bytes.clone(),
        fired: fired.clone(),
    });
    let output = Arc::new(Mutex::new(writer));

    publish_response(
        control.as_ref(),
        &id,
        &token,
        &output,
        &json!({ "jsonrpc": "2.0", "id": "cancel-during-write", "result": {} }),
    );
    assert!(*fired.lock().unwrap());
    assert!(
        !bytes.lock().unwrap().is_empty(),
        "cancel at/after the first write does not retract the response"
    );
    assert!(!token.load(Ordering::SeqCst));
    assert!(control.state.lock().unwrap().active.is_none());

    // A stale cancel after publication is a no-op; the id is reusable with a
    // fresh token and the old cancellation must not leak into it.
    control.cancel(&id);
    assert!(matches!(control.queue(&id), Admission::Admitted));
    let fresh = control.begin(&id);
    assert!(!fresh.load(Ordering::SeqCst));
    assert!(!Arc::ptr_eq(&token, &fresh));
    control.finish(&id, &fresh);
}


#[test]
fn pending_to_active_cancellation_transition_has_no_lost_window() {
    use std::sync::{atomic::Ordering, Arc, Barrier};

    for iteration in 0..200 {
        let control = Arc::new(Control::default());
        let id = RequestId::Number(iteration);
        assert!(matches!(control.queue(&id), Admission::Admitted));
        let barrier = Arc::new(Barrier::new(2));
        let worker = {
            let control = control.clone();
            let id = id.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                control.begin(&id)
            })
        };
        barrier.wait();
        control.cancel(&id);
        let flag = worker.join().expect("worker");
        assert!(
            flag.load(Ordering::SeqCst),
            "cancellation lost across pending-to-active transition at iteration {iteration}"
        );
    }
}
