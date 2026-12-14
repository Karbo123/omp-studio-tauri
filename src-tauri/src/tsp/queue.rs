// omp 的排队区（dock 里的 `omp.queue`）：读条目、模拟 omp 的取回顺序、校验重排。
//
// TUI 只暴露了 `queue.edit`（而且不分条目，永远取回当前队列最后一条）和 Alt+Up 取回（`popLastQueuedMessage`）：
// 先取回最后一条 Steering，再取回最后一条 Follow-Up。Studio 的移除 / 重排 / 指定条目编辑都是把队列全部取回到
// 主进程手里，再按目标顺序重新排队（见 tasks/runner.rs 的 change_queued_messages）。这里是不依赖进程的纯逻辑。
use serde_json::Value;

use super::document::{live_surfaces, tree_nodes, DocNode, DocSurface, TspDocument};

pub const QUEUE_COL_ROLE: &str = "omp.queue";
pub const QUEUE_ITEM_ROLE: &str = "omp.queue.item";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueuedKind {
    Steering,
    FollowUp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedItem {
    pub id: String,
    pub kind: QueuedKind,
}

fn item_kind(surface: &DocSurface, node: &DocNode) -> QueuedKind {
    for id in &node.c {
        let Some(child) = surface.nodes.get(id) else {
            continue;
        };
        match child.role() {
            Some("omp.queue.icon.follow-up") => return QueuedKind::FollowUp,
            Some("omp.queue.icon.steering") => return QueuedKind::Steering,
            _ => {}
        }
    }
    if node.p.get("title").and_then(Value::as_str) == Some("After yield") {
        QueuedKind::FollowUp
    } else {
        QueuedKind::Steering
    }
}

/// 当前活文档里的排队条目，按 omp 的显示顺序（Steering 组在前，Follow-Up 组在后）。
pub fn queue_items(doc: &TspDocument) -> Vec<QueuedItem> {
    let mut out = Vec::new();
    for surface in live_surfaces(doc) {
        let Some(dock) = surface.nodes.get("dock") else {
            continue;
        };
        let Some(queue) = tree_nodes(surface, &dock.id)
            .into_iter()
            .find(|node| node.role() == Some(QUEUE_COL_ROLE))
        else {
            continue;
        };
        for id in &queue.c {
            let Some(node) = surface.nodes.get(id) else {
                continue;
            };
            if node.role() != Some(QUEUE_ITEM_ROLE) {
                continue;
            }
            out.push(QueuedItem {
                id: node.id.clone(),
                kind: item_kind(surface, node),
            });
        }
    }
    out
}

/// omp 的 `popLastQueuedMessage` 顺序：所有 Steering 从后往前，再所有 Follow-Up 从后往前。
pub fn pop_order(items: &[QueuedItem]) -> Vec<QueuedItem> {
    let mut order = Vec::with_capacity(items.len());
    let mut remaining: Vec<QueuedItem> = items.to_vec();
    while !remaining.is_empty() {
        let index = remaining
            .iter()
            .rposition(|item| item.kind == QueuedKind::Steering)
            .or_else(|| {
                remaining
                    .iter()
                    .rposition(|item| item.kind == QueuedKind::FollowUp)
            });
        let Some(index) = index else {
            break;
        };
        order.push(remaining.remove(index));
    }
    order
}

/// 重排的目标顺序必须是当前全部条目的一个排列，而且只在同类型组内调整（不能把 Follow-Up 拖到 Steering 前面）。
pub fn validate_reorder(
    current: &[QueuedItem],
    ordered_ids: &[String],
) -> Result<Vec<QueuedItem>, String> {
    if ordered_ids.len() != current.len() {
        return Err("the queued message list changed; try again".into());
    }
    let mut desired = Vec::with_capacity(current.len());
    for id in ordered_ids {
        let Some(item) = current.iter().find(|item| &item.id == id) else {
            return Err("the queued message list changed; try again".into());
        };
        if desired
            .iter()
            .any(|existing: &QueuedItem| &existing.id == id)
        {
            return Err("duplicate queued message id".into());
        }
        desired.push(item.clone());
    }
    // 目标序列和当前序列逐个位置的组类型必须一致：重排只能在 Steering 或 After-yield 组内进行。
    if desired
        .iter()
        .map(|item| item.kind)
        .ne(current.iter().map(|item| item.kind))
    {
        return Err("queued messages can only be reordered within Steering or After-yield".into());
    }
    Ok(desired)
}

/// 去掉指定条目后的顺序（移除 / 编辑）。条目不存在时报错。
pub fn without_item(current: &[QueuedItem], item_id: &str) -> Result<Vec<QueuedItem>, String> {
    if !current.iter().any(|item| item.id == item_id) {
        return Err("the queued message is no longer there".into());
    }
    Ok(current
        .iter()
        .filter(|item| item.id != item_id)
        .cloned()
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsp::document::DocMessage;
    use serde_json::json;

    fn item(id: &str, kind: QueuedKind) -> QueuedItem {
        QueuedItem {
            id: id.to_string(),
            kind,
        }
    }

    fn doc_with_queue() -> TspDocument {
        let mut doc = TspDocument::new();
        doc.apply(&DocMessage::Open(json!({ "id": "s:1", "mode": "inline" })));
        doc.apply(&DocMessage::Frame(json!({
            "sf": "s:1",
            "s": 1,
            "ops": [
                ["add", "dock", "s:1", null, { "id": "dock", "k": "col" }],
                ["add", "q", "dock", null, { "id": "q", "k": "col", "p": { "role": "omp.queue" } }],
                ["add", "q.Steering%2F0", "q", null, {
                    "id": "q.Steering%2F0", "k": "row", "p": { "role": "omp.queue.item", "title": "Steering" },
                    "c": [{ "id": "q.Steering%2F0/icon", "k": "icon", "p": { "role": "omp.queue.icon.steering" } }]
                }],
                ["add", "q.Steering%2F1", "q", null, {
                    "id": "q.Steering%2F1", "k": "row", "p": { "role": "omp.queue.item" },
                    "c": [{ "id": "q.Steering%2F1/icon", "k": "icon", "p": { "role": "omp.queue.icon.steering" } }]
                }],
                ["add", "q.After yield%2F0", "q", null, {
                    "id": "q.After yield%2F0", "k": "row", "p": { "role": "omp.queue.item", "title": "After yield" },
                    "c": [{ "id": "q.After yield%2F0/icon", "k": "icon", "p": { "role": "omp.queue.icon.follow-up" } }]
                }],
                ["add", "q.After yield%2F1", "q", null, {
                    "id": "q.After yield%2F1", "k": "row", "p": { "role": "omp.queue.item", "title": "After yield" }
                }]
            ]
        })));
        doc
    }

    #[test]
    fn reads_queue_in_display_order_and_kind() {
        let doc = doc_with_queue();
        assert_eq!(
            queue_items(&doc),
            vec![
                item("q.Steering%2F0", QueuedKind::Steering),
                item("q.Steering%2F1", QueuedKind::Steering),
                item("q.After yield%2F0", QueuedKind::FollowUp),
                item("q.After yield%2F1", QueuedKind::FollowUp),
            ]
        );
    }

    #[test]
    fn pops_steering_then_follow_up_from_the_end() {
        let items = queue_items(&doc_with_queue());
        assert_eq!(
            pop_order(&items),
            vec![
                item("q.Steering%2F1", QueuedKind::Steering),
                item("q.Steering%2F0", QueuedKind::Steering),
                item("q.After yield%2F1", QueuedKind::FollowUp),
                item("q.After yield%2F0", QueuedKind::FollowUp),
            ]
        );
    }

    #[test]
    fn reorder_only_within_the_same_kind_group() {
        let items = queue_items(&doc_with_queue());
        let ordered = vec![
            "q.Steering%2F1".to_string(),
            "q.Steering%2F0".to_string(),
            "q.After yield%2F1".to_string(),
            "q.After yield%2F0".to_string(),
        ];
        assert_eq!(
            validate_reorder(&items, &ordered).unwrap(),
            vec![
                item("q.Steering%2F1", QueuedKind::Steering),
                item("q.Steering%2F0", QueuedKind::Steering),
                item("q.After yield%2F1", QueuedKind::FollowUp),
                item("q.After yield%2F0", QueuedKind::FollowUp),
            ]
        );
        let crossed = vec![
            "q.After yield%2F0".to_string(),
            "q.Steering%2F0".to_string(),
            "q.Steering%2F1".to_string(),
            "q.After yield%2F1".to_string(),
        ];
        assert!(validate_reorder(&items, &crossed).is_err());
        let mut wrong = ordered.clone();
        wrong.pop();
        assert!(validate_reorder(&items, &wrong).is_err());
        let mut duplicate = ordered;
        duplicate[0] = "q.Steering%2F0".into();
        assert!(validate_reorder(&items, &duplicate).is_err());
    }

    #[test]
    fn without_item_removes_the_requested_entry() {
        let items = queue_items(&doc_with_queue());
        assert_eq!(
            without_item(&items, "q.Steering%2F0").unwrap(),
            vec![
                item("q.Steering%2F1", QueuedKind::Steering),
                item("q.After yield%2F0", QueuedKind::FollowUp),
                item("q.After yield%2F1", QueuedKind::FollowUp),
            ]
        );
        assert!(without_item(&items, "nope").is_err());
    }
}
