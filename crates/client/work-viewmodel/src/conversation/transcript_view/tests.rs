use super::*;
use crate::transcript::TranscriptOrder;
use serde_json::json;

#[test]
fn goal_notices_and_automatic_turns_have_their_own_rows() {
    let generated = "Continue the active goal until it is complete. This is automatic continuation #3; the full objective persists across turns.\n\nSource notice\n\n<goal_objective>\nBuild A &amp; B\n</goal_objective>\n\n<goal_id>\ninternal-guard\n</goal_id>\nGuard text\n\nGoal-mode rules:\nInternal instructions";
    let history = [
        json!({"role":"custom","kind":"custom","entryId":"notice","content":[{"type":"text","text":"**Goal paused.**"}],"data":{"customType":"goal","display":true,"details":{"status":"paused","iteration":2}}}),
        json!({"role":"custom","entryId":"hidden","content":"private","data":{"customType":"goal","display":false}}),
        json!({"role":"custom","entryId":"other","content":"private","data":{"customType":"unrelated","display":true}}),
        json!({"role":"custom","entryId":"live","content":generated,"data":{"customType":"goal","display":true,"details":{"goalId":"internal-guard","iteration":3}}}),
        json!({"role":"user","entryId":"legacy","content":generated}),
        json!({"role":"user","entryId":"user","content":"Work on the active goal until it is complete.\n\nMy instructions"}),
    ];
    let output = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    let parts = output["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[0]["readingKey"], "goal/notice");
    assert_eq!(parts[0]["text"], "**Goal paused.**");
    assert_eq!(parts[0]["phase"], "status");
    assert_eq!(parts[0]["source"], "Goal");
    for (part, entry) in parts[1..3].iter().zip(["goal/live", "goal/legacy"]) {
        assert_eq!(part["kind"], "notice");
        assert_eq!(part["readingKey"], entry);
        assert_eq!(part["phase"], "continued");
        assert_eq!(part["text"], "Build A & B");
        assert!(part.get("forkEntryId").is_none());
    }
    assert_eq!(parts[3]["role"], "user");
    assert!(!output.to_string().contains("internal-guard"));
}

#[test]
fn goal_resume_and_revision_prompts_project_without_internal_instructions() {
    let mut history = Vec::new();
    for (index, heading) in [
        "The user explicitly resumed the paused goal. Continue working toward it.",
        "The goal was waiting for an external event and the user resumed it. Recheck that external state before continuing.",
        "The active goal objective was updated and supersedes every previous objective. Do not keep working on work that only served the previous objective.",
    ].into_iter().enumerate() {
        let prompt = format!("{heading}\n\nHeader\n\n<goal_objective>\nImprove the fixture\n</goal_objective>\n\n<goal_id>\ninternal-guard\n</goal_id>\n\nGoal-mode rules:\nInternal instructions");
        history.push(json!({"kind":"user","entryId":format!("goal-{index}"),"content":[{"type":"text","text":prompt}]}));
    }
    history.push(json!({"role":"user","entryId":"user","content":"The user explicitly resumed the paused goal. Continue working toward it.\n\nA human message."}));
    let output = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    let parts = output["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 4);
    for part in &parts[..3] {
        assert_eq!(part["kind"], "notice");
        assert_eq!(part["phase"], "resumed");
        assert_eq!(part["text"], "Improve the fixture");
    }
    assert_eq!(parts[3]["role"], "user");
    assert!(!output.to_string().contains("internal-guard"));
}

#[test]
fn notice_projection_uses_the_registered_source_and_stable_key() {
    let mut builder = Builder {
        live_tools: HashMap::new(),
        parts: Vec::new(),
        activity: Vec::new(),
        seen_tools: HashSet::new(),
        collapsed: false,
        streaming_tail: false,
        attachment: None,
        defer_tool_arguments: false,
    };
    builder.notice(
        ExtensionNotice {
            namespace: "test-checkpoint",
            source: "Checkpoint",
            phase: NoticePhase::Status,
            text: "Checkpoint saved".into(),
        },
        Some("host-entry"),
        1,
    );
    let [
        Part::Notice {
            key,
            reading_key,
            entry_id,
            source,
            phase,
            text,
        },
    ] = builder.parts.as_slice()
    else {
        panic!("expected one status row");
    };
    assert_eq!(key, "test-checkpoint/row/1");
    assert_eq!(reading_key.as_deref(), Some("test-checkpoint/host-entry"));
    assert_eq!(entry_id.as_deref(), Some("host-entry"));
    assert_eq!(*source, "Checkpoint");
    assert!(!phase.starts_turn());
    assert_eq!(text, "Checkpoint saved");
}

#[test]
fn old_goal_prompt_with_an_attachment_stays_a_user_message() {
    let prompt = "Work on the active goal until it is complete.\n\n<goal_objective>\nFixture\n</goal_objective>\n\n<goal_id>\nid\n</goal_id>\n\nGoal-mode rules:\nRules";
    let history = [json!({"role":"user","content":[
        {"type":"text","text":prompt},
        {"type":"image","data":"fixture"},
    ]})];
    let output = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    assert_eq!(output["parts"][0]["kind"], "message");
    assert_eq!(output["parts"][0]["role"], "user");
}

#[test]
fn native_attachments_keep_order_and_tool_ownership_without_serializing_payloads() {
    let history = [
        json!({"role":"user","entryId":"u","content":{"type":"image","data":"user-payload"}}),
        json!({"role":"assistant","entryId":"a","content":[
            {"type":"text","text":"before"},
            {"type":"video","data":"video-payload"},
            {"type":"toolCall","id":"call","name":"render"},
            {"type":"file","data":"file-payload"},
            {"type":"text","text":"after"},
        ]}),
        json!({"role":"toolResult","toolCallId":"call","isError":false,"content":[
            {"type":"image","data":"tool-payload"},
        ]}),
    ];
    let rows = TranscriptOrder::default().update("scope", &history, &[]);
    let view = present_with_attachments(
        &rows,
        &history,
        &[],
        None,
        None,
        PendingRequests::default(),
        Some(|value, _| matches!(value["type"].as_str(), Some("image" | "file" | "video"))),
    );
    let [
        Part::Message {
            attachments: user, ..
        },
        Part::Message { text: before, .. },
        Part::Message {
            attachments: video, ..
        },
        Part::Activity { items, .. },
        Part::Message {
            attachments: file, ..
        },
        Part::Message {
            text: after,
            rating_entry_id,
            ..
        },
    ] = view.parts.as_slice()
    else {
        panic!("unexpected transcript layout")
    };
    let [ActivityItem::Tool { block, .. }] = items.as_slice() else {
        panic!("expected one tool")
    };
    assert_eq!(block.result_message, Some(2));
    for (refs, data) in [
        (user, "user-payload"),
        (video, "video-payload"),
        (file, "file-payload"),
        (&block.attachments, "tool-payload"),
    ] {
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].get(&history).unwrap()["data"], data);
    }
    assert_eq!(
        (before.as_str(), after.as_str(), rating_entry_id.as_deref()),
        ("before", "after", Some("a"))
    );
    assert!(!serde_json::to_string(&view).unwrap().contains("-payload"));
}

fn view(
    history: &[Value],
    blocks: &[MessageBlock],
    phase: RunPhase,
    pending: PendingRequests,
) -> Value {
    let rows = TranscriptOrder::default().update("scope", history, blocks);
    serde_json::to_value(present(
        &rows,
        history,
        blocks,
        Some(&phase),
        Some(&ConnectionState::Online),
        pending,
    ))
    .unwrap()
}
fn tool(status: ToolStatus) -> MessageBlock {
    MessageBlock::ToolCall {
        id: "call".into(),
        name: "bash".into(),
        arguments: "{}".into(),
        output: "output".into(),
        status,
    }
}
#[test]
fn tagged_reasoning_is_separate_during_streaming_and_after_history_takes_over() {
    let phase = RunPhase::Text;
    for (text, reasoning, answer) in [
        ("<thi", None, None),
        ("<think>draft plan</thi", Some("draft plan"), None),
        (
            "<think>draft plan</think>\n\n**Answer**",
            Some("draft plan"),
            Some("**Answer**"),
        ),
    ] {
        let data = view(
            &[],
            &[MessageBlock::Text {
                id: "reply-text-0".into(),
                text: text.into(),
            }],
            phase.clone(),
            PendingRequests::default(),
        );
        assert_reasoning_and_answer(&data, reasoning, answer);
    }

    for content in [
        json!(" <think>draft plan</think>\n\n**Answer**"),
        json!([{"type":"text","text":"<think>draft plan</think>\n\n**Answer**"}]),
    ] {
        let data = view(
            &[json!({"role":"assistant", "entryId":"reply", "content":content})],
            &[],
            RunPhase::Settled(SettlementOutcome::Completed),
            PendingRequests::default(),
        );
        assert_reasoning_and_answer(&data, Some("draft plan"), Some("**Answer**"));
        assert_eq!(
            data["parts"][0]["key"],
            "activity/text/reply-text-0/thinking"
        );
        assert_eq!(data["parts"][1]["ratingEntryId"], "reply");
    }
}

fn assert_reasoning_and_answer(data: &Value, reasoning: Option<&str>, answer: Option<&str>) {
    let parts = data["parts"].as_array().unwrap();
    assert_eq!(
        parts.len(),
        usize::from(reasoning.is_some()) + usize::from(answer.is_some())
    );
    if let Some(reasoning) = reasoning {
        assert_eq!(parts[0]["kind"], "activity");
        assert_eq!(parts[0]["items"][0]["text"], reasoning);
    }
    if let Some(answer) = answer {
        let part = parts.last().unwrap();
        assert_eq!(part["kind"], "message");
        assert_eq!(part["text"], answer);
    }
}

#[test]
fn tagged_reasoning_preserves_markdown_examples_and_user_text() {
    for (role, text) in [
        ("assistant", "```xml\n<think>example</think>\n```"),
        ("assistant", "Use <think>example</think> in the example."),
        ("assistant", "    <think>indented example</think>"),
        ("user", "<think>literal user input</think>"),
    ] {
        let data = view(
            &[json!({"role":role,"entryId":"example","content":text})],
            &[],
            RunPhase::Ready,
            PendingRequests::default(),
        );
        assert_reasoning_and_answer(&data, None, Some(text));
    }
}

#[test]
fn reading_keys_use_history_identity_without_replacing_render_keys() {
    let prompt = json!({"entryId": "user-id", "role": "user", "content": "prompt"});
    let reply = json!({"messageId": "answer-id", "role": "assistant", "content": [
        {"type": "text", "text": "first"}, {"type": "text", "text": "second"}
    ]});
    let first = view(
        &[prompt.clone(), reply.clone()],
        &[],
        RunPhase::Ready,
        PendingRequests::default(),
    );
    let shifted = view(
        &[
            json!({"role": "user", "content": "anonymous"}),
            prompt,
            reply,
            json!({"id": "", "role": "assistant", "content": "empty identity"}),
        ],
        &[MessageBlock::Text {
            id: "draft-text-0".into(),
            text: "streamed".into(),
        }],
        RunPhase::Ready,
        PendingRequests::default(),
    );
    let parts = shifted["parts"].as_array().unwrap();
    assert_ne!(first["parts"][0]["key"], parts[1]["key"]);
    for (index, key) in [
        "user/user-id",
        "text/answer-id-text-0",
        "text/answer-id-text-1",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(first["parts"][index]["readingKey"], *key);
        assert_eq!(parts[index + 1]["readingKey"], *key);
    }
    for index in [0, 4, 5] {
        assert!(parts[index].get("readingKey").is_none());
    }
}

#[test]
fn completed_tool_does_not_imply_agent_completion() {
    for phase in [
        RunPhase::Tool,
        RunPhase::AwaitingSettlement,
        RunPhase::Ready,
    ] {
        let value = view(
            &[],
            &[tool(ToolStatus::Completed)],
            phase,
            PendingRequests::default(),
        );
        assert_eq!(value["parts"][0]["collapsed"], false);
        assert_ne!(value["observation"], "已完成");
    }
}
#[test]
fn only_known_completed_settlement_defaults_to_collapsed() {
    for (outcome, collapsed, label) in [
        (SettlementOutcome::Completed, true, "已完成"),
        (SettlementOutcome::Failed, false, "运行失败"),
        (SettlementOutcome::Interrupted, false, "已中断"),
        (SettlementOutcome::Suspended, false, "已挂起"),
        (SettlementOutcome::Declined, false, "已拒绝"),
        (
            SettlementOutcome::Unknown("new-value".into()),
            false,
            "结算结果未知",
        ),
    ] {
        let value = view(
            &[],
            &[tool(ToolStatus::Completed)],
            RunPhase::Settled(outcome),
            PendingRequests::default(),
        );
        assert_eq!(value["parts"][0]["collapsed"], collapsed);
        assert_eq!(value["observation"], label);
    }
}
#[test]
fn old_completed_observation_cannot_collapse_pending_or_unknown_request() {
    for pending in [
        PendingRequests {
            submitting: true,
            ..Default::default()
        },
        PendingRequests {
            awaiting_reply: true,
            ..Default::default()
        },
        PendingRequests {
            cancelling: true,
            ..Default::default()
        },
        PendingRequests {
            configuring: true,
            ..Default::default()
        },
        PendingRequests {
            uncertain: true,
            ..Default::default()
        },
    ] {
        let value = view(
            &[],
            &[tool(ToolStatus::Completed)],
            RunPhase::Settled(SettlementOutcome::Completed),
            pending,
        );
        assert_eq!(value["parts"][0]["collapsed"], false);
        assert_ne!(value["observation"], "已完成");
        assert_ne!(value["observationTone"], "success");
    }
}
#[test]
fn reconnect_does_not_present_old_terminal_as_current_fact() {
    let blocks = [tool(ToolStatus::Completed)];
    let rows = TranscriptOrder::default().update("scope", &[], &blocks);
    let value = serde_json::to_value(present(
        &rows,
        &[],
        &blocks,
        Some(&RunPhase::Settled(SettlementOutcome::Completed)),
        Some(&ConnectionState::Reconnecting),
        PendingRequests::default(),
    ))
    .unwrap();
    assert_eq!(value["observation"], "连接恢复中，等待新观察");
    assert_eq!(value["parts"][0]["collapsed"], false);
}
#[test]
fn prose_is_a_sibling_outside_activity_and_cancelled_is_not_success() {
    let blocks = [
        tool(ToolStatus::Cancelled),
        MessageBlock::Text {
            id: "answer".into(),
            text: "final answer".into(),
        },
    ];
    let value = view(
        &[],
        &blocks,
        RunPhase::Settled(SettlementOutcome::Interrupted),
        PendingRequests::default(),
    );
    assert_eq!(value["parts"][0]["kind"], "activity");
    assert_eq!(
        value["parts"][0]["items"][0]["block"]["statusLabel"],
        "已取消"
    );
    assert_eq!(value["parts"][1]["kind"], "message");
    assert_eq!(value["parts"][1]["text"], "final answer");
}
#[test]
fn history_tools_survive_projection_absorption_and_result_is_not_assistant_prose() {
    let history = [
        json!({"id":"message", "role":"assistant", "content":[{"type":"toolCall","id":"call","name":"bash","arguments":{"command":"pwd"}}]}),
        json!({"id":"result", "role":"toolResult", "toolCallId":"call","isError":true,"content":[{"type":"text","text":"actual failure"}]}),
        json!({"id":"answer", "role":"assistant", "content":"explanation"}),
    ];
    let value = view(
        &history,
        &[tool(ToolStatus::Completed)],
        RunPhase::Ready,
        PendingRequests::default(),
    );
    assert_eq!(value["parts"].as_array().unwrap().len(), 2);
    let item = &value["parts"][0]["items"][0];
    assert_eq!(item["key"], "tool/call");
    assert_eq!(item["block"]["status"], "failed");
    assert_eq!(item["block"]["output"], "actual failure");
    assert_eq!(value["parts"][1]["text"], "explanation");
}
#[test]
fn desktop_resolves_tool_arguments_from_the_original_history_only_when_needed() {
    let history = [json!({"role":"assistant", "content":[
        {"type":"toolCall","id":"a","name":"read","arguments":{"path":"README.md"}},
        {"type":"toolCall","id":"b","name":"bash","input":"pwd"},
        {"type":"toolCall","id":"c","name":"list"},
    ]})];
    let rows = TranscriptOrder::default().update("scope", &history, &[]);
    let native = present_with_history_refs(
        &rows,
        &history,
        &[],
        None,
        None,
        PendingRequests::default(),
        |_, _| false,
    );
    let [Part::Activity { items, .. }] = native.parts.as_slice() else {
        panic!("expected one activity group");
    };
    let expected = [r#"{"path":"README.md"}"#, "pwd", ""];
    assert_eq!(items.len(), expected.len());
    for (item, expected) in items.iter().zip(expected) {
        let ActivityItem::Tool { block, .. } = item else {
            panic!("expected a tool call");
        };
        assert_eq!(block.arguments, "");
        assert_eq!(block.display_arguments(&history), expected);
    }
    let wire = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    for (index, expected) in expected.iter().enumerate() {
        assert_eq!(
            wire["parts"][0]["items"][index]["block"]["arguments"],
            *expected
        );
    }
}

#[test]
fn history_call_without_result_has_unknown_not_running_or_success_status() {
    let history = [
        json!({"id":"message","role":"assistant","content":[{"type":"toolCall","id":"call","name":"read","arguments":{}}]}),
    ];
    let value = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    assert_eq!(value["parts"][0]["items"][0]["block"]["status"], "unknown");
    assert_eq!(
        value["parts"][0]["items"][0]["block"]["statusLabel"],
        "结果未观察"
    );
}
#[test]
fn private_reasoning_signatures_images_and_unknown_roles_never_become_prose() {
    let history = [
        json!({"id":"a","role":"assistant","content":[{"type":"thinking","thinking":"private","redacted":true,"text":"private"},{"type":"image","text":"image secret"},{"type":"custom","text":"opaque secret"},{"type":"text","text":"public"}]}),
        json!({"id":"s","role":"system","content":"system secret"}),
    ];
    let value = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    let text = value.to_string();
    assert!(text.contains("public"));
    for hidden in ["private", "secret", "signature"] {
        assert!(!text.contains(hidden));
    }
    assert_eq!(value["parts"].as_array().unwrap().len(), 1);
}
#[test]
fn empty_streaming_thinking_does_not_create_an_activity_row() {
    let blocks = [
        MessageBlock::Thinking {
            id: "reply-thinking-0".into(),
            text: String::new(),
        },
        MessageBlock::Text {
            id: "reply-text-1".into(),
            text: "answer".into(),
        },
    ];
    let result = view(&[], &blocks, RunPhase::Text, PendingRequests::default());
    assert_reasoning_and_answer(&result, None, Some("answer"));
}

#[test]
fn permitted_thinking_stays_inside_activity_not_answer() {
    let history = [
        json!({"id":"a","role":"assistant","content":[{"type":"thinking","thinking":"visible reasoning","signature":"opaque"},{"type":"text","text":"answer"}]}),
    ];
    let value = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    assert_eq!(value["parts"][0]["items"][0]["kind"], "note");
    assert_eq!(value["parts"][1]["text"], "answer");
    assert!(!value.to_string().contains("opaque"));
}

#[test]
fn failure_cancellation_unknown_and_running_items_keep_attention_even_after_completed_settlement() {
    for status in [
        ToolStatus::Failed,
        ToolStatus::Cancelled,
        ToolStatus::Running,
    ] {
        let value = view(
            &[],
            &[tool(status)],
            RunPhase::Settled(SettlementOutcome::Completed),
            PendingRequests::default(),
        );
        assert_eq!(value["parts"][0]["attention"], true);
        assert_eq!(value["parts"][0]["collapsed"], false);
    }
}

#[test]
fn fork_anchors_require_canonical_message_history() {
    let history = [
        json!({"entryId":"prompt","role":"user","content":"question"}),
        json!({"entryId":"pending-user","__rpiClientAnonymousId":true,"role":"user","content":"unresolved prompt"}),
        json!({"entryId":"pending","__rpiClientAnonymousId":true,"role":"assistant","content":"unresolved"}),
        json!({"entryId":"previous","__rpiClientAnonymousId":true,"__rpiClientCanonicalId":"committed","role":"assistant","content":"reconciled"}),
    ];
    let blocks = [MessageBlock::Text {
        id: "streamed-text-0".into(),
        text: "live projection".into(),
    }];
    let result = view(
        &history,
        &blocks,
        RunPhase::Ready,
        PendingRequests::default(),
    );
    let parts = result["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 5);
    assert_eq!(parts[0]["forkEntryId"], "prompt");
    assert!(parts[0].get("ratingEntryId").is_none());
    assert_eq!(parts[3]["forkEntryId"], "committed");
    assert_eq!(parts[3]["ratingEntryId"], "committed");
    for index in [1, 2, 4] {
        assert!(parts[index].get("forkEntryId").is_none());
        assert!(parts[index].get("ratingEntryId").is_none());
    }
}

#[test]
fn a_reply_with_several_text_parts_has_one_rating_target() {
    let history = [json!({"entryId":"reply","role":"assistant","content":[
        {"type":"text","text":"first"},
        {"type":"thinking","thinking":"working"},
        {"type":"text","text":"last"},
        {"type":"text","text":" "}
    ]})];
    let result = view(&history, &[], RunPhase::Ready, PendingRequests::default());
    let rated_parts: Vec<_> = result["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part.get("ratingEntryId").is_some())
        .collect();
    assert_eq!(rated_parts.len(), 1);
    assert_eq!(rated_parts[0]["text"], "last");
    assert_eq!(rated_parts[0]["ratingEntryId"], "reply");
}

#[test]
fn canonical_text_identity_survives_scalar_and_content_array_history_transfer() {
    for content in [json!("answer"), json!([{"type":"text","text":"answer"}])] {
        let blocks = [MessageBlock::Text {
            id: "message-text-0".into(),
            text: "answer".into(),
        }];
        let mut order = TranscriptOrder::default();
        let rows = order.update("scope", &[], &blocks);
        let before = serde_json::to_value(present(
            &rows,
            &[],
            &blocks,
            None,
            None,
            PendingRequests::default(),
        ))
        .unwrap();
        let history = [json!({"entryId":"message","role":"assistant","content":content})];
        let rows = order.update("scope", &history, &blocks);
        let after = serde_json::to_value(present(
            &rows,
            &history,
            &blocks,
            None,
            None,
            PendingRequests::default(),
        ))
        .unwrap();
        assert_eq!(before["parts"][0]["key"], after["parts"][0]["key"]);
        assert_eq!(after["parts"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn failed_model_reply_keeps_partial_text_and_reports_the_error_once() {
    let message = json!({
        "role": "assistant", "entryId": "answer",
        "stopReason": "error", "errorMessage": "HTTP 429: insufficient_quota",
        "content": [{"type": "text", "text": "Partial reply"}],
    });
    let mut run = work_core::RunProjection::new("scope");
    run.apply(work_core::Event {
        id: "end".into(),
        seq: Some(1),
        kind: work_core::api::events::normalize_event("message_end", &json!({"message": message}))
            .unwrap(),
    });
    for (history, blocks) in [
        (&[][..], run.blocks.as_slice()),
        (std::slice::from_ref(&message), run.blocks.as_slice()),
        (std::slice::from_ref(&message), &[][..]),
    ] {
        let value = view(
            history,
            blocks,
            RunPhase::Settled(SettlementOutcome::Failed),
            PendingRequests::default(),
        );
        let parts = value["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["text"], "Partial reply");
        assert_eq!(
            parts[1],
            json!({"kind":"failure", "key":"failure/answer", "detail":"HTTP 429: insufficient_quota"})
        );
    }
    let message =
        json!({"role":"assistant", "entryId":"answer", "stopReason":"error", "content":[]});
    let value = view(&[message], &[], RunPhase::Ready, PendingRequests::default());
    assert_eq!(value["parts"][0]["kind"], "failure");
    assert_eq!(value["parts"][0]["detail"], "");
}

#[test]
fn unnamed_calls_are_hidden_and_observed_names_survive_history_merge() {
    let history = [
        json!({"role":"assistant","entryId":"a","content":[
            {"type":"toolCall","id":"call"},
            {"type":"toolCall","id":"unnamed","name":"  "},
            {"type":"toolCall","id":"named-by-result"},
            {"type":"text","text":"reply"}
        ]}),
        json!({"role":"toolResult","toolCallId":"named-by-result","toolName":"vendor.inspect","isError":false,"content":"result"}),
    ];
    let mut block = tool(ToolStatus::Running);
    let MessageBlock::ToolCall { name, .. } = &mut block else {
        unreachable!()
    };
    name.clear();
    let unnamed = view(
        &[],
        std::slice::from_ref(&block),
        RunPhase::Tool,
        PendingRequests::default(),
    );
    assert_eq!(unnamed["parts"], json!([]));

    let named = view(
        &history,
        &[tool(ToolStatus::Running)],
        RunPhase::Tool,
        PendingRequests::default(),
    );
    let items = named["parts"][0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["block"]["name"], "bash");
    assert_eq!(items[1]["block"]["name"], "vendor.inspect");
    assert_eq!(named["parts"][1]["text"], "reply");
}

#[test]
fn tool_summary_keeps_its_identity_and_progress_when_history_takes_ownership() {
    let mut blocks = vec![
        MessageBlock::Thinking {
            id: "message-thinking-0".into(),
            text: "plan".into(),
        },
        tool(ToolStatus::Running),
    ];
    let call = json!({"role":"assistant", "entryId":"message", "content":[
        {"type":"toolCall", "id":"call", "name":"bash", "arguments":{}}
    ]});
    let before = view(&[], &blocks, RunPhase::Tool, PendingRequests::default());
    let key = &before["parts"][0]["key"];
    let MessageBlock::ToolCall { output, .. } = &mut blocks[1] else {
        unreachable!()
    };
    *output = "partial result".into();
    let live = view(
        std::slice::from_ref(&call),
        &blocks,
        RunPhase::Tool,
        PendingRequests::default(),
    );
    let live = &live["parts"][0];
    assert_eq!(&live["key"], key);
    assert_eq!(live["items"][0]["block"]["status"], "running");
    assert_eq!(live["items"][0]["block"]["output"], "partial result");

    let settled = view(
        &[
            call,
            json!({"role":"toolResult", "toolCallId":"call", "isError":false,"content":"final result"}),
        ],
        &blocks,
        RunPhase::Settled(SettlementOutcome::Completed),
        PendingRequests::default(),
    );
    let settled = &settled["parts"][0];
    assert_eq!(&settled["key"], key);
    assert_eq!(settled["items"][0]["block"]["status"], "completed");
    assert_eq!(settled["items"][0]["block"]["output"], "final result");
}
