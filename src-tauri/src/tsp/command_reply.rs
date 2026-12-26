// omp 对斜杠命令的文字回话：主进程等命令结果、读会话开关状态都只经这里读。
// 对应 Electron 版 shared/tsp/command-reply.ts：omp 18.x 是 `toast`（role `omp.toast.status`，常复用节点只换文字）；
// omp 19.x 默认状态句是 main 里一行 `row role=omp.notice.info`，id 每次新生成；拒绝 / 出错是 warning / error 行。
// 新旧之分靠 key：notice 是 `<surface>/<id>`；toast 是 `<surface>/<id>#<文字>`（同一个节点换文字算新回话）。
use std::collections::HashSet;

use super::document::{live_surfaces, plain_text, tree_nodes, DocNode, DocSurface, TspDocument};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyTone {
    Toast,
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandReply {
    pub key: String,
    pub tone: ReplyTone,
    pub text: String,
}

pub fn reply_tone(role: &str) -> Option<ReplyTone> {
    match role {
        "omp.notice.info" => Some(ReplyTone::Info),
        "omp.notice.warning" => Some(ReplyTone::Warning),
        "omp.notice.error" => Some(ReplyTone::Error),
        _ => None,
    }
}

/// notice 行下所有 text 节点的文字（单行消息是一个 text；带正文的多行消息在一个 col 里，逐行连起来）。
fn notice_text(surface: &DocSurface, row: &DocNode) -> String {
    tree_nodes(surface, &row.id)
        .into_iter()
        .filter(|node| node.k == "text")
        .map(plain_text)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 文档里 omp 的全部回话（文档顺序）。
pub fn command_replies(doc: &TspDocument) -> Vec<CommandReply> {
    let mut replies = Vec::new();
    for surface in live_surfaces(doc) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k == "toast" {
                let Some(role) = node.role() else { continue };
                if !role.starts_with("omp.toast") {
                    continue;
                }
                let text = plain_text(node);
                if text.is_empty() {
                    continue;
                }
                replies.push(CommandReply {
                    key: format!("{}/{}#{}", surface.id, node.id, text),
                    tone: ReplyTone::Toast,
                    text,
                });
                continue;
            }
            if node.k != "row" {
                continue;
            }
            let Some(tone) = node.role().and_then(reply_tone) else {
                continue;
            };
            let text = notice_text(surface, node);
            if text.is_empty() {
                continue;
            }
            replies.push(CommandReply {
                key: format!("{}/{}", surface.id, node.id),
                tone,
                text,
            });
        }
    }
    replies
}

/// 发命令之前记下的已有回话。
pub fn reply_mark(doc: &TspDocument) -> HashSet<String> {
    command_replies(doc)
        .into_iter()
        .map(|reply| reply.key)
        .collect()
}

/// omp 自己冒出来、和刚发的命令无关的回话：新进程起来约一秒后的 MCP 挂载通知、后台作业结束。
fn is_ambient(text: &str) -> bool {
    text.starts_with("xdev: ")
        || (text.starts_with("Background task ") && text.ends_with(" completed"))
}

/// `before`（发命令前的 `reply_mark`）之后新出现的回话，去掉 omp 自发的通知。
pub fn fresh_replies(doc: &TspDocument, before: &HashSet<String>) -> Vec<CommandReply> {
    command_replies(doc)
        .into_iter()
        .filter(|reply| !before.contains(&reply.key) && !is_ambient(&reply.text))
        .collect()
}

/// 回话是不是 omp 的拒绝 / 出错：warning / error 行。toast 和 info 行是普通回话。
pub fn is_refusal(reply: &CommandReply) -> bool {
    matches!(reply.tone, ReplyTone::Warning | ReplyTone::Error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsp::document::DocMessage;
    use serde_json::json;

    fn replay(jsonl: &str) -> TspDocument {
        let mut document = TspDocument::new();
        for line in jsonl.lines() {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(body) = value.get("body").cloned() else {
                continue;
            };
            match value.get("verb").and_then(serde_json::Value::as_str) {
                Some("o") => {
                    document.apply(&DocMessage::Open(body));
                }
                Some("f") => {
                    document.apply(&DocMessage::Frame(body));
                }
                Some("x") => {
                    document.apply(&DocMessage::Close(body));
                }
                _ => {}
            }
        }
        document
    }

    #[test]
    fn reads_notice_rows_from_omp_19_fixture() {
        let doc = replay(include_str!(
            "../../../fixtures/tsp/status-replies-19.jsonl"
        ));
        let replies = command_replies(&doc);
        assert!(replies.iter().any(|reply| {
            reply.tone == ReplyTone::Info
                && reply.text == "Skill listing disabled for this session."
        }));
        assert!(replies.iter().any(|reply| {
            reply.tone == ReplyTone::Error
                && reply.text == "No task matched \"zzz\". Use /todo to list current tasks."
        }));
        let mark = reply_mark(&doc);
        assert!(fresh_replies(&doc, &mark).is_empty());
    }

    #[test]
    fn fresh_replies_filters_ambient_notices() {
        let mut doc = TspDocument::new();
        doc.apply(&DocMessage::Open(
            json!({"id":"s:1","mode":"inline","title":"omp","role":"omp.session"}),
        ));
        doc.apply(&DocMessage::Frame(json!({
            "sf":"s:1","s":1,
            "ops":[
                ["add","main","s:1",null,{"id":"main","k":"col"}],
                ["add","a","main",null,{"id":"a","k":"row","p":{"role":"omp.notice.info"}}],
                ["add","a/t","a",null,{"id":"a/t","k":"text","p":{"text":"xdev: xd://: mounted /x"}}],
                ["add","b","main",null,{"id":"b","k":"row","p":{"role":"omp.notice.info"}}],
                ["add","b/t","b",null,{"id":"b/t","k":"text","p":{"text":"Background task bg_1 completed"}}]
            ]
        })));
        assert!(fresh_replies(&doc, &HashSet::new()).is_empty());
        doc.apply(&DocMessage::Frame(json!({
            "sf":"s:1","s":2,
            "ops":[
                ["add","c","main",null,{"id":"c","k":"row","p":{"role":"omp.notice.info"}}],
                ["add","c/t","c",null,{"id":"c/t","k":"text","p":{"text":"Skill listing: on."}}]
            ]
        })));
        let fresh = fresh_replies(&doc, &HashSet::new());
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].text, "Skill listing: on.");
        let mark = reply_mark(&doc);
        assert!(fresh_replies(&doc, &mark).is_empty());
    }
}
