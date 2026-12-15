// 侧栏整理元数据：userData/sidebar-organize.json（语义文件夹归属 + 会话标签）。
// studio 自己的元数据，不写 ~/.omp。所有变更先在快照副本上做，写盘成功才替换内存（失败回滚）。
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::commands::arg;
use crate::settings::{read_json_file, write_json_atomic};
use crate::state::AppState;

const FILE_VERSION: u64 = 1;
pub const MAX_FOLDERS: usize = 200;
pub const MAX_FOLDER_NAME_CHARS: usize = 40;
/// root 深度 0，最深 4：共 5 层。
pub const MAX_FOLDER_DEPTH: usize = 4;
pub const MAX_TAGS: usize = 200;
pub const MAX_TAG_CHARS: usize = 32;
pub const MAX_SESSION_TAGS: usize = 20;
pub const MAX_SESSION_KEYS: usize = 5000;
pub const MAX_ORDER_GROUPS: usize = 500;
pub const MAX_ORDER_KEYS: usize = 5000;
const MAX_ID_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticFolder {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarOrganize {
    pub folders: Vec<SemanticFolder>,
    pub session_folders: BTreeMap<String, String>,
    pub tags: Vec<String>,
    pub session_tags: BTreeMap<String, Vec<String>>,
    pub item_order: BTreeMap<String, Vec<String>>,
}

fn sanitize_order(order: &[String]) -> Result<Vec<String>, String> {
    if order.len() > MAX_ORDER_KEYS {
        return Err(format!("顺序最多 {MAX_ORDER_KEYS} 项"));
    }
    let mut seen = HashSet::new();
    let mut clean = Vec::with_capacity(order.len());
    for key in order {
        validate_id(key, "order")?;
        if seen.insert(key.clone()) {
            clean.push(key.clone());
        }
    }
    Ok(clean)
}

pub struct SidebarOrganizeStore {
    value: SidebarOrganize,
    file: PathBuf,
}

impl SidebarOrganizeStore {
    pub fn load(file: PathBuf) -> Self {
        let value = match read_json_file(&file) {
            None => SidebarOrganize::default(),
            Some(raw) => match raw.get("version").and_then(Value::as_u64) {
                Some(version) if version == FILE_VERSION => sanitize(&raw),
                Some(version) => {
                    log::warn!(
                        "{} 的 version {version} 不支持，按默认空数据处理",
                        file.display()
                    );
                    SidebarOrganize::default()
                }
                None => {
                    log::warn!("{} 缺少 version，按默认空数据处理", file.display());
                    SidebarOrganize::default()
                }
            },
        };
        Self { value, file }
    }

    pub fn get(&self) -> SidebarOrganize {
        self.value.clone()
    }

    pub fn create_folder(
        &mut self,
        name: &str,
        parent_id: Option<&str>,
    ) -> Result<SidebarOrganize, String> {
        let name = validate_folder_name(name)?;
        let parent = match parent_id {
            Some(id) => {
                validate_id(id, "parentId")?;
                if !self.value.folders.iter().any(|folder| folder.id == id) {
                    return Err("父文件夹不存在".into());
                }
                Some(id.to_string())
            }
            None => None,
        };
        if self.value.folders.len() >= MAX_FOLDERS {
            return Err(format!("语义文件夹最多 {MAX_FOLDERS} 个"));
        }
        let depth = match parent.as_deref() {
            Some(id) => folder_depth(&self.value.folders, id)
                .map(|depth| depth + 1)
                .unwrap_or(MAX_FOLDER_DEPTH + 1),
            None => 0,
        };
        if depth > MAX_FOLDER_DEPTH {
            return Err(format!("语义文件夹最多嵌套 {} 层", MAX_FOLDER_DEPTH + 1));
        }
        ensure_unique_sibling(&self.value.folders, &name, parent.as_deref(), None)?;
        let mut next = self.value.clone();
        next.folders.push(SemanticFolder {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            parent_id: parent,
        });
        self.commit(next)
    }

    pub fn rename_folder(
        &mut self,
        folder_id: &str,
        name: &str,
    ) -> Result<SidebarOrganize, String> {
        validate_id(folder_id, "folderId")?;
        let name = validate_folder_name(name)?;
        let index = self
            .value
            .folders
            .iter()
            .position(|folder| folder.id == folder_id)
            .ok_or_else(|| "文件夹不存在".to_string())?;
        let parent = self.value.folders[index].parent_id.clone();
        ensure_unique_sibling(
            &self.value.folders,
            &name,
            parent.as_deref(),
            Some(folder_id),
        )?;
        let mut next = self.value.clone();
        next.folders[index].name = name;
        self.commit(next)
    }

    /// 拖拽语义文件夹：改父文件夹并在目标同级里插到 before_id 前面（None = 移到同级最后）；
    /// 不允许移进自己 / 自己的后代、超过 5 层或和目标同级重名；整棵子树跟着移动。
    pub fn move_folder(
        &mut self,
        folder_id: &str,
        parent_id: Option<&str>,
        before_id: Option<&str>,
    ) -> Result<SidebarOrganize, String> {
        validate_id(folder_id, "folderId")?;
        let index = self
            .value
            .folders
            .iter()
            .position(|folder| folder.id == folder_id)
            .ok_or_else(|| "文件夹不存在".to_string())?;
        if let Some(parent) = parent_id {
            validate_id(parent, "parentId")?;
            if !self.value.folders.iter().any(|folder| folder.id == parent) {
                return Err("父文件夹不存在".into());
            }
            if parent == folder_id || is_descendant(&self.value.folders, parent, folder_id) {
                return Err("不能把文件夹移到自己或子文件夹里面".into());
            }
        }
        if let Some(before) = before_id {
            validate_id(before, "beforeId")?;
            if before == folder_id {
                return Err("不能移动到自身前后".into());
            }
            let target = self
                .value
                .folders
                .iter()
                .find(|folder| folder.id == before)
                .ok_or_else(|| "目标文件夹不存在".to_string())?;
            if target.parent_id.as_deref() != parent_id {
                return Err("目标文件夹不在目标层级".into());
            }
        }
        let name = self.value.folders[index].name.clone();
        ensure_unique_sibling(&self.value.folders, &name, parent_id, Some(folder_id))?;
        let new_depth = match parent_id {
            Some(parent) => folder_depth(&self.value.folders, parent)
                .map(|depth| depth + 1)
                .ok_or_else(|| "父文件夹层级无效".to_string())?,
            None => 0,
        };
        let subtree_height = max_relative_depth(&self.value.folders, folder_id)
            .ok_or_else(|| "文件夹层级无效".to_string())?;
        if new_depth + subtree_height > MAX_FOLDER_DEPTH {
            return Err(format!("语义文件夹最多嵌套 {} 层", MAX_FOLDER_DEPTH + 1));
        }
        let mut next = self.value.clone();
        let mut moved = next.folders.remove(index);
        moved.parent_id = parent_id.map(str::to_owned);
        let insert_at = match before_id {
            Some(before) => next
                .folders
                .iter()
                .position(|folder| folder.id == before)
                .ok_or_else(|| "目标文件夹不存在".to_string())?,
            None => next.folders.len(),
        };
        next.folders.insert(insert_at, moved);
        self.commit(next)
    }

    /// 递归删除文件夹分支；里面会话的归属清掉，会话本身和标签不动。
    pub fn delete_folder(&mut self, folder_id: &str) -> Result<SidebarOrganize, String> {
        validate_id(folder_id, "folderId")?;
        if !self
            .value
            .folders
            .iter()
            .any(|folder| folder.id == folder_id)
        {
            return Err("文件夹不存在".into());
        }
        let mut removed = HashSet::new();
        removed.insert(folder_id.to_string());
        loop {
            let mut changed = false;
            for folder in &self.value.folders {
                if removed.contains(&folder.id) {
                    continue;
                }
                if folder
                    .parent_id
                    .as_deref()
                    .is_some_and(|parent| removed.contains(parent))
                {
                    removed.insert(folder.id.clone());
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut next = self.value.clone();
        next.folders.retain(|folder| !removed.contains(&folder.id));
        next.session_folders
            .retain(|_, folder| !removed.contains(folder));
        // 被删语义文件夹的分组顺序也一起丢掉（路径组不受影响）。
        next.item_order
            .retain(|key, _| !removed.iter().any(|id| key == &format!("semantic:{id}")));
        self.commit(next)
    }

    /// 记住分组里的手动行顺序；空顺序删除该组记录（回到默认排序）。
    pub fn set_item_order(
        &mut self,
        group_key: &str,
        order: &[String],
    ) -> Result<SidebarOrganize, String> {
        validate_id(group_key, "groupKey")?;
        let clean = sanitize_order(order)?;
        let mut next = self.value.clone();
        if clean.is_empty() {
            next.item_order.remove(group_key);
        } else {
            if !next.item_order.contains_key(group_key) && next.item_order.len() >= MAX_ORDER_GROUPS
            {
                return Err(format!("手动排序分组最多 {MAX_ORDER_GROUPS} 个"));
            }
            next.item_order.insert(group_key.to_string(), clean);
        }
        self.commit(next)
    }

    /// 跨语义文件夹拖拽：把会话归属改到目标文件夹（None = 未分类）并同时写入目标分组的手动顺序。
    /// 旧分组里这条会话的 key 一并清掉（以及其它分组里的同 key 残留），一次写盘，不留半成品。
    pub fn move_session_with_order(
        &mut self,
        session_id: &str,
        folder_id: Option<&str>,
        order: &[String],
    ) -> Result<SidebarOrganize, String> {
        validate_id(session_id, "sessionId")?;
        let target_group = match folder_id {
            None => "semantic:__uncategorized".to_string(),
            Some(folder_id) => {
                validate_id(folder_id, "folderId")?;
                if !self
                    .value
                    .folders
                    .iter()
                    .any(|folder| folder.id == folder_id)
                {
                    return Err("文件夹不存在".into());
                }
                if !self.value.session_folders.contains_key(session_id)
                    && self.value.session_folders.len() >= MAX_SESSION_KEYS
                {
                    return Err(format!(
                        "会话归属数量已达上限（最多 {MAX_SESSION_KEYS} 个）"
                    ));
                }
                format!("semantic:{folder_id}")
            }
        };
        let clean = sanitize_order(order)?;
        let source_key = format!("sid:{session_id}");
        let mut next = self.value.clone();
        for (group_key, keys) in next.item_order.iter_mut() {
            if group_key.starts_with("semantic:") && group_key != &target_group {
                keys.retain(|key| key != &source_key);
            }
        }
        next.item_order.retain(|_, keys| !keys.is_empty());
        match folder_id {
            None => {
                next.session_folders.remove(session_id);
            }
            Some(folder_id) => {
                next.session_folders
                    .insert(session_id.to_string(), folder_id.to_string());
            }
        }
        if clean.is_empty() {
            next.item_order.remove(&target_group);
        } else {
            if !next.item_order.contains_key(&target_group)
                && next.item_order.len() >= MAX_ORDER_GROUPS
            {
                return Err(format!("手动排序分组最多 {MAX_ORDER_GROUPS} 个"));
            }
            next.item_order.insert(target_group, clean);
        }
        self.commit(next)
    }

    pub fn assign_session_folder(
        &mut self,
        session_id: &str,
        folder_id: Option<&str>,
    ) -> Result<SidebarOrganize, String> {
        validate_id(session_id, "sessionId")?;
        let mut next = self.value.clone();
        match folder_id {
            None => {
                next.session_folders.remove(session_id);
            }
            Some(folder_id) => {
                validate_id(folder_id, "folderId")?;
                if !self
                    .value
                    .folders
                    .iter()
                    .any(|folder| folder.id == folder_id)
                {
                    return Err("文件夹不存在".into());
                }
                if !self.value.session_folders.contains_key(session_id)
                    && self.value.session_folders.len() >= MAX_SESSION_KEYS
                {
                    return Err(format!(
                        "会话归属数量已达上限（最多 {MAX_SESSION_KEYS} 个）"
                    ));
                }
                next.session_folders
                    .insert(session_id.to_string(), folder_id.to_string());
            }
        }
        self.commit(next)
    }

    pub fn set_session_tags(
        &mut self,
        session_id: &str,
        tags: &[String],
    ) -> Result<SidebarOrganize, String> {
        validate_id(session_id, "sessionId")?;
        let mut next = self.value.clone();
        // 现有标签字典（创建顺序）：身份键 → 规范显示名。
        let mut dict_order: Vec<(String, String)> = next
            .tags
            .iter()
            .map(|display| (display.to_lowercase(), display.clone()))
            .collect();
        let mut dict_by_key: HashMap<String, String> = dict_order.iter().cloned().collect();
        let mut seen = HashSet::new();
        let mut requested: Vec<(String, String)> = Vec::new();
        for raw in tags {
            let Some((key, display)) = normalize_tag(raw) else {
                continue;
            };
            if arg::utf16_len(&display) > MAX_TAG_CHARS {
                return Err(format!("标签名最多 {MAX_TAG_CHARS} 个字符"));
            }
            if !seen.insert(key.clone()) {
                continue;
            }
            // 已有标签忽略大小写复用显示写法；新标签按本次首次出现的写法入字典。
            let canonical = match dict_by_key.get(&key) {
                Some(existing) => existing.clone(),
                None => {
                    dict_by_key.insert(key.clone(), display.clone());
                    dict_order.push((key.clone(), display.clone()));
                    display
                }
            };
            requested.push((key, canonical));
        }
        if requested.len() > MAX_SESSION_TAGS {
            return Err(format!("一个会话最多 {MAX_SESSION_TAGS} 个标签"));
        }
        if !requested.is_empty()
            && !next.session_tags.contains_key(session_id)
            && next.session_tags.len() >= MAX_SESSION_KEYS
        {
            return Err(format!(
                "会话标签数量已达上限（最多 {MAX_SESSION_KEYS} 个）"
            ));
        }
        if requested.is_empty() {
            next.session_tags.remove(session_id);
        } else {
            next.session_tags.insert(
                session_id.to_string(),
                requested
                    .iter()
                    .map(|(_, display)| display.clone())
                    .collect(),
            );
        }
        // 未使用的标签自动从字典和列表移除。
        let used = used_tag_keys(&next.session_tags);
        let new_tags: Vec<String> = dict_order
            .into_iter()
            .filter(|(key, _)| used.contains(key))
            .map(|(_, display)| display)
            .collect();
        if new_tags.len() > MAX_TAGS {
            return Err(format!("标签数量已达上限（最多 {MAX_TAGS} 个）"));
        }
        next.tags = new_tags;
        self.commit(next)
    }

    /// 分叉 / 回溯换文件时把源会话的标签继承给目标会话；目标已有条目（包括空条目）不覆盖。
    pub fn inherit_tags(&mut self, from_session: &str, to_session: &str) -> Result<(), String> {
        validate_id(from_session, "fromSession")?;
        validate_id(to_session, "toSession")?;
        if from_session == to_session {
            return Ok(());
        }
        if self.value.session_tags.contains_key(to_session) {
            return Ok(());
        }
        let Some(from_tags) = self.value.session_tags.get(from_session).cloned() else {
            return Ok(());
        };
        if from_tags.is_empty() {
            return Ok(());
        }
        if self.value.session_tags.len() >= MAX_SESSION_KEYS {
            return Err(format!(
                "会话标签数量已达上限（最多 {MAX_SESSION_KEYS} 个）"
            ));
        }
        let mut next = self.value.clone();
        next.session_tags.insert(to_session.to_string(), from_tags);
        self.commit(next)?;
        Ok(())
    }

    /// 清理已经不存在的会话条目；没有实际变更时不写盘。
    pub fn prune_sessions(&mut self, existing: &HashSet<String>) -> Result<(), String> {
        let mut next = self.value.clone();
        next.session_folders
            .retain(|session_id, _| existing.contains(session_id));
        next.session_tags
            .retain(|session_id, _| existing.contains(session_id));
        // 手动顺序里引用的历史会话 id 也剪掉；任务行 key（tid:）没有会话文件时仍保留。
        for keys in next.item_order.values_mut() {
            keys.retain(|key| match key.strip_prefix("sid:") {
                Some(session_id) => existing.contains(session_id),
                None => true,
            });
        }
        next.item_order.retain(|_, keys| !keys.is_empty());
        let used = used_tag_keys(&next.session_tags);
        next.tags
            .retain(|display| used.contains(&display.to_lowercase()));
        if next == self.value {
            return Ok(());
        }
        self.commit(next)?;
        Ok(())
    }

    fn commit(&mut self, next: SidebarOrganize) -> Result<SidebarOrganize, String> {
        self.write(&next)?;
        self.value = next;
        Ok(self.value.clone())
    }

    fn write(&self, value: &SidebarOrganize) -> Result<(), String> {
        let mut raw = serde_json::to_value(value).map_err(|error| error.to_string())?;
        if let Some(record) = raw.as_object_mut() {
            record.insert("version".into(), json!(FILE_VERSION));
        }
        write_json_atomic(&self.file, &raw).map_err(|error| {
            let message = format!("保存 {} 失败: {error}", self.file.display());
            log::error!("{message}");
            message
        })
    }
}

fn used_tag_keys(session_tags: &BTreeMap<String, Vec<String>>) -> HashSet<String> {
    let mut used = HashSet::new();
    for list in session_tags.values() {
        for display in list {
            used.insert(display.to_lowercase());
        }
    }
    used
}

fn validate_id(value: &str, name: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    if arg::utf16_len(value) > MAX_ID_CHARS {
        return Err(format!("{name} 超过 {MAX_ID_CHARS} 个字符"));
    }
    Ok(())
}

fn validate_folder_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("文件夹名称不能为空".into());
    }
    if arg::utf16_len(name) > MAX_FOLDER_NAME_CHARS {
        return Err(format!("文件夹名称最多 {MAX_FOLDER_NAME_CHARS} 个字符"));
    }
    Ok(name.to_string())
}

fn ensure_unique_sibling(
    folders: &[SemanticFolder],
    name: &str,
    parent: Option<&str>,
    except_id: Option<&str>,
) -> Result<(), String> {
    let key = name.to_lowercase();
    let duplicate = folders.iter().any(|folder| {
        folder.parent_id.as_deref() == parent
            && Some(folder.id.as_str()) != except_id
            && folder.name.to_lowercase() == key
    });
    if duplicate {
        return Err("同级已有同名文件夹".into());
    }
    Ok(())
}

/// candidate 是不是 ancestor 的后代（沿 parent 链往上找，带环保护）。
fn is_descendant(folders: &[SemanticFolder], candidate: &str, ancestor: &str) -> bool {
    let mut current = Some(candidate);
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if id == ancestor {
            return true;
        }
        if !seen.insert(id) {
            return false;
        }
        current = folders
            .iter()
            .find(|folder| folder.id == id)
            .and_then(|folder| folder.parent_id.as_deref());
    }
    false
}

/// 以 root 为根的子树里，最深的相对层数（root 自己 = 0）。
fn max_relative_depth(folders: &[SemanticFolder], root: &str) -> Option<usize> {
    let root_depth = folder_depth(folders, root)?;
    let mut max = 0;
    for folder in folders {
        if !is_descendant(folders, &folder.id, root) {
            continue;
        }
        let depth = folder_depth(folders, &folder.id)?;
        if depth < root_depth {
            return None;
        }
        max = max.max(depth - root_depth);
    }
    Some(max)
}

fn folder_depth(folders: &[SemanticFolder], id: &str) -> Option<usize> {
    let mut current = Some(id);
    let mut depth = 0;
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !seen.insert(id) {
            return None;
        }
        let folder = folders.iter().find(|folder| folder.id == id)?;
        match folder.parent_id.as_deref() {
            Some(parent) => {
                depth += 1;
                current = Some(parent);
            }
            None => return Some(depth),
        }
    }
    None
}

/// 折叠空白 + 去掉开头 `#`（含连续 `#` 与随后的空白）。
fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 标签规范化：返回 (身份键, 显示名)；空串返回 None。
fn normalize_tag(raw: &str) -> Option<(String, String)> {
    let mut text = normalize_whitespace(raw);
    loop {
        let stripped = text.trim_start_matches('#');
        if stripped.len() == text.len() {
            break;
        }
        text = normalize_whitespace(stripped);
    }
    if text.is_empty() {
        return None;
    }
    let key = text.to_lowercase();
    Some((key, text))
}

fn sanitize(raw: &Value) -> SidebarOrganize {
    let mut out = SidebarOrganize::default();
    let Some(record) = raw.as_object() else {
        return out;
    };

    // ── 语义文件夹：丢弃坏记录，解析父子关系、层级、成环、同级重名 ──
    struct Candidate {
        id: String,
        name: String,
        parent_id: Option<String>,
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut candidate_ids: HashSet<String> = HashSet::new();
    if let Some(list) = record.get("folders").and_then(Value::as_array) {
        for item in list {
            let Some(folder) = item.as_object() else {
                continue;
            };
            let Some(id) = folder
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && arg::utf16_len(id) <= MAX_ID_CHARS)
            else {
                continue;
            };
            if !candidate_ids.insert(id.to_string()) {
                continue;
            }
            let Some(name) = folder.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Ok(name) = validate_folder_name(name) else {
                candidate_ids.remove(id);
                continue;
            };
            let parent_id = match folder.get("parentId") {
                None | Some(Value::Null) => None,
                Some(Value::String(parent))
                    if !parent.is_empty() && arg::utf16_len(parent) <= MAX_ID_CHARS =>
                {
                    Some(parent.clone())
                }
                _ => {
                    candidate_ids.remove(id);
                    continue;
                }
            };
            candidates.push(Candidate {
                id: id.to_string(),
                name,
                parent_id,
            });
        }
    }

    // pending 状态：0 = 未解决，1 = 接受，2 = 拒绝。按创建顺序多轮解析，最后仍未解决（成环 /
    // 父不存在 / 父被拒）的拒绝。
    let mut state = vec![0u8; candidates.len()];
    let mut depths: HashMap<String, usize> = HashMap::new();
    let mut siblings: HashMap<Option<String>, HashSet<String>> = HashMap::new();
    loop {
        let mut changed = false;
        for (index, candidate) in candidates.iter().enumerate() {
            if state[index] != 0 {
                continue;
            }
            let depth = match candidate.parent_id.as_deref() {
                None => 0,
                Some(parent) => match depths.get(parent) {
                    Some(parent_depth) => parent_depth + 1,
                    None => continue,
                },
            };
            if depth > MAX_FOLDER_DEPTH {
                state[index] = 2;
                changed = true;
                continue;
            }
            let sibling_key = candidate.parent_id.clone();
            let name_key = candidate.name.to_lowercase();
            let taken = siblings.entry(sibling_key).or_default().contains(&name_key);
            if taken {
                state[index] = 2;
                changed = true;
                continue;
            }
            state[index] = 1;
            changed = true;
            depths.insert(candidate.id.clone(), depth);
            siblings
                .entry(candidate.parent_id.clone())
                .or_default()
                .insert(name_key);
        }
        if !changed {
            break;
        }
    }
    for (index, candidate) in candidates.into_iter().enumerate() {
        if state[index] != 1 {
            continue;
        }
        out.folders.push(SemanticFolder {
            id: candidate.id,
            name: candidate.name,
            parent_id: candidate.parent_id,
        });
    }
    let folder_ids: HashSet<&str> = out
        .folders
        .iter()
        .map(|folder| folder.id.as_str())
        .collect();

    // ── 会话归属：丢弃未知 / 已丢弃文件夹，限制 key 数 ──
    if let Some(map) = record.get("sessionFolders").and_then(Value::as_object) {
        for (session_id, folder) in map {
            if out.session_folders.len() >= MAX_SESSION_KEYS {
                break;
            }
            if session_id.is_empty() || arg::utf16_len(session_id) > MAX_ID_CHARS {
                continue;
            }
            let Some(folder_id) = folder.as_str() else {
                continue;
            };
            if !folder_ids.contains(folder_id) {
                continue;
            }
            out.session_folders
                .insert(session_id.clone(), folder_id.to_string());
        }
    }

    // ── 标签字典：规范显示名、大小写身份去重、最多 200 ──
    let mut dict_order: Vec<(String, String)> = Vec::new();
    let mut dict_by_key: HashMap<String, String> = HashMap::new();
    if let Some(list) = record.get("tags").and_then(Value::as_array) {
        for item in list {
            if dict_order.len() >= MAX_TAGS {
                break;
            }
            let Some(raw) = item.as_str() else {
                continue;
            };
            let Some((key, display)) = normalize_tag(raw) else {
                continue;
            };
            if arg::utf16_len(&display) > MAX_TAG_CHARS || dict_by_key.contains_key(&key) {
                continue;
            }
            dict_by_key.insert(key.clone(), display.clone());
            dict_order.push((key, display));
        }
    }

    // ── 会话标签：只保留字典里的标签（未注册标签丢弃），大小写去重、每会话最多 20 ──
    let mut used: HashSet<String> = HashSet::new();
    if let Some(map) = record.get("sessionTags").and_then(Value::as_object) {
        for (session_id, tags) in map {
            if out.session_tags.len() >= MAX_SESSION_KEYS {
                break;
            }
            if session_id.is_empty() || arg::utf16_len(session_id) > MAX_ID_CHARS {
                continue;
            }
            let Some(list) = tags.as_array() else {
                continue;
            };
            let mut seen = HashSet::new();
            let mut normalized = Vec::new();
            for item in list {
                if normalized.len() >= MAX_SESSION_TAGS {
                    break;
                }
                let Some(raw) = item.as_str() else {
                    continue;
                };
                let Some((key, _)) = normalize_tag(raw) else {
                    continue;
                };
                let Some(canonical) = dict_by_key.get(&key) else {
                    continue;
                };
                if !seen.insert(key.clone()) {
                    continue;
                }
                normalized.push(canonical.clone());
                used.insert(key);
            }
            if !normalized.is_empty() {
                out.session_tags.insert(session_id.clone(), normalized);
            }
        }
    }
    // ── 分组手动顺序：只保留合法 key，去重、限制分组数和每组项数 ──
    if let Some(map) = record.get("itemOrder").and_then(Value::as_object) {
        for (group_key, order) in map {
            if out.item_order.len() >= MAX_ORDER_GROUPS {
                break;
            }
            if group_key.is_empty() || arg::utf16_len(group_key) > MAX_ID_CHARS {
                continue;
            }
            let Some(list) = order.as_array() else {
                continue;
            };
            let mut keys = Vec::new();
            let mut seen = HashSet::new();
            for item in list {
                if keys.len() >= MAX_ORDER_KEYS {
                    break;
                }
                let Some(key) = item.as_str() else {
                    continue;
                };
                if key.is_empty() || arg::utf16_len(key) > MAX_ID_CHARS {
                    continue;
                }
                if seen.insert(key.to_string()) {
                    keys.push(key.to_string());
                }
            }
            if !keys.is_empty() {
                out.item_order.insert(group_key.clone(), keys);
            }
        }
    }
    // 未被任何会话使用的标签从字典移除，保持字典创建顺序。
    out.tags = dict_order
        .into_iter()
        .filter(|(key, _)| used.contains(key))
        .map(|(_, display)| display)
        .collect();
    out
}

// ───── IPC 命令 ─────

fn at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

fn parse_id(value: &Value, name: &str) -> Result<String, String> {
    let text = arg::string(value, name)?;
    if text.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    if arg::utf16_len(&text) > MAX_ID_CHARS {
        return Err(format!("{name} 超过 {MAX_ID_CHARS} 个字符"));
    }
    Ok(text)
}

fn parse_optional_id(value: &Value, name: &str) -> Result<Option<String>, String> {
    if value.is_null() {
        return Ok(None);
    }
    parse_id(value, name).map(Some)
}

fn parse_tags(value: &Value) -> Result<Vec<String>, String> {
    let list = value
        .as_array()
        .ok_or_else(|| "tags 必须是字符串数组".to_string())?;
    let mut tags = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        tags.push(arg::string(item, &format!("tags[{index}]"))?);
    }
    Ok(tags)
}

fn snapshot(value: SidebarOrganize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn get_organize(state: &AppState) -> Result<Value, String> {
    snapshot(state.organize.lock().get())
}

fn move_semantic_folder(
    state: &AppState,
    folder_id: &Value,
    parent_id: &Value,
    before_id: &Value,
) -> Result<Value, String> {
    let folder_id = parse_id(folder_id, "folderId")?;
    let parent_id = parse_optional_id(parent_id, "parentId")?;
    let before_id = parse_optional_id(before_id, "beforeId")?;
    let next = state.organize.lock().move_folder(
        &folder_id,
        parent_id.as_deref(),
        before_id.as_deref(),
    )?;
    snapshot(next)
}

fn create_folder(state: &AppState, name: &Value, parent_id: &Value) -> Result<Value, String> {
    let name = arg::string(name, "name")?;
    let parent_id = parse_optional_id(parent_id, "parentId")?;
    let next = state
        .organize
        .lock()
        .create_folder(&name, parent_id.as_deref())?;
    snapshot(next)
}

fn rename_folder(state: &AppState, folder_id: &Value, name: &Value) -> Result<Value, String> {
    let folder_id = parse_id(folder_id, "folderId")?;
    let name = arg::string(name, "name")?;
    let next = state.organize.lock().rename_folder(&folder_id, &name)?;
    snapshot(next)
}

fn delete_folder(state: &AppState, folder_id: &Value) -> Result<Value, String> {
    let folder_id = parse_id(folder_id, "folderId")?;
    let next = state.organize.lock().delete_folder(&folder_id)?;
    snapshot(next)
}

fn assign_session_folder(
    state: &AppState,
    session_id: &Value,
    folder_id: &Value,
) -> Result<Value, String> {
    let session_id = parse_id(session_id, "sessionId")?;
    let folder_id = parse_optional_id(folder_id, "folderId")?;
    let next = state
        .organize
        .lock()
        .assign_session_folder(&session_id, folder_id.as_deref())?;
    snapshot(next)
}

fn set_session_tags(state: &AppState, session_id: &Value, tags: &Value) -> Result<Value, String> {
    let session_id = parse_id(session_id, "sessionId")?;
    let tags = parse_tags(tags)?;
    let next = state.organize.lock().set_session_tags(&session_id, &tags)?;
    snapshot(next)
}

fn parse_order(value: &Value) -> Result<Vec<String>, String> {
    let list = value
        .as_array()
        .ok_or_else(|| "order 必须是字符串数组".to_string())?;
    let mut keys = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        keys.push(arg::string(item, &format!("order[{index}]"))?);
    }
    Ok(keys)
}

fn move_semantic_session(
    state: &AppState,
    session_id: &Value,
    folder_id: &Value,
    order: &Value,
) -> Result<Value, String> {
    let session_id = parse_id(session_id, "sessionId")?;
    let folder_id = parse_optional_id(folder_id, "folderId")?;
    let order = parse_order(order)?;
    let next =
        state
            .organize
            .lock()
            .move_session_with_order(&session_id, folder_id.as_deref(), &order)?;
    snapshot(next)
}

fn set_item_order(state: &AppState, group_key: &Value, order: &Value) -> Result<Value, String> {
    let group_key = parse_id(group_key, "groupKey")?;
    let next = state
        .organize
        .lock()
        .set_item_order(&group_key, &parse_order(order)?)?;
    snapshot(next)
}

pub fn dispatch(
    _app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        // ── 侧栏整理（语义文件夹 / 标签） ──
        "getSidebarOrganize" => get_organize(state),
        "createSemanticFolder" => create_folder(state, &at(args, 0), &at(args, 1)),
        "renameSemanticFolder" => rename_folder(state, &at(args, 0), &at(args, 1)),
        "moveSemanticFolder" => {
            move_semantic_folder(state, &at(args, 0), &at(args, 1), &at(args, 2))
        }
        "deleteSemanticFolder" => delete_folder(state, &at(args, 0)),
        "assignSessionFolder" => assign_session_folder(state, &at(args, 0), &at(args, 1)),
        "moveSemanticSession" => {
            move_semantic_session(state, &at(args, 0), &at(args, 1), &at(args, 2))
        }
        "setSessionTags" => set_session_tags(state, &at(args, 0), &at(args, 1)),
        "setSidebarItemOrder" => set_item_order(state, &at(args, 0), &at(args, 1)),
        _ => return None,
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TempFile {
        dir: PathBuf,
        file: PathBuf,
    }

    impl TempFile {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "omp-studio-sidebar-organize-{tag}-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("sidebar-organize.json");
            Self { dir, file }
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn open_store(temp: &TempFile) -> SidebarOrganizeStore {
        SidebarOrganizeStore::load(temp.file.clone())
    }

    #[test]
    fn missing_bad_or_unknown_version_falls_back_to_default() {
        let temp = TempFile::new("load");
        assert_eq!(open_store(&temp).get(), SidebarOrganize::default());

        std::fs::write(&temp.file, "not json").unwrap();
        assert_eq!(open_store(&temp).get(), SidebarOrganize::default());

        std::fs::write(&temp.file, r#"{"version":2,"folders":[]}"#).unwrap();
        assert_eq!(open_store(&temp).get(), SidebarOrganize::default());

        std::fs::write(&temp.file, r#"{"folders":[]}"#).unwrap();
        assert_eq!(open_store(&temp).get(), SidebarOrganize::default());
    }

    #[test]
    fn sanitize_drops_invalid_folders_and_entries() {
        let folders = json!([
            { "id": "f1", "name": "工作", "parentId": null },
            { "id": "f2", "name": "子项", "parentId": "f1" },
            // 重复 id
            { "id": "f1", "name": "另一个", "parentId": null },
            // 成环
            { "id": "c1", "name": "环一", "parentId": "c2" },
            { "id": "c2", "name": "环二", "parentId": "c1" },
            // 父不存在
            { "id": "m1", "name": "孤儿", "parentId": "missing" },
            // 深度 5 层：d0 → d4 接受，d5 拒绝
            { "id": "d0", "name": "d0", "parentId": null },
            { "id": "d1", "name": "d1", "parentId": "d0" },
            { "id": "d2", "name": "d2", "parentId": "d1" },
            { "id": "d3", "name": "d3", "parentId": "d2" },
            { "id": "d4", "name": "d4", "parentId": "d3" },
            { "id": "d5", "name": "d5", "parentId": "d4" },
            // 同级重名（大小写不敏感）
            { "id": "w1", "name": "Work", "parentId": null },
            { "id": "w2", "name": "work", "parentId": null },
            // 空名 / 超长名
            { "id": "e1", "name": "  ", "parentId": null },
            { "id": "l1", "name": "x".repeat(41), "parentId": null }
        ]);
        let raw = json!({
            "version": 1,
            "folders": folders,
            "sessionFolders": {
                "s1": "f1",
                "s2": "missing",
                "s3": "d5",
                "": "f1",
                "s4": "f2"
            },
            "tags": ["Work", "work", "Bug", "#bug", "Orphan", 42, "  "],
            "sessionTags": {
                "s1": ["work", "WORK", " #bug ", "unregistered", "Bug"],
                "s2": ["mystery"],
                "s3": ["Orphan"],
                "s4": ["Orphan", "orphan"]
            }
        });
        let organize = sanitize(&raw);
        let ids: Vec<&str> = organize
            .folders
            .iter()
            .map(|folder| folder.id.as_str())
            .collect();
        assert_eq!(ids, ["f1", "f2", "d0", "d1", "d2", "d3", "d4", "w1"]);
        let f2 = organize.folders.iter().find(|f| f.id == "f2").unwrap();
        assert_eq!(f2.parent_id.as_deref(), Some("f1"));
        assert_eq!(
            organize.session_folders.get("s1").map(String::as_str),
            Some("f1")
        );
        assert_eq!(
            organize.session_folders.get("s4").map(String::as_str),
            Some("f2")
        );
        assert!(!organize.session_folders.contains_key("s2"));
        assert!(!organize.session_folders.contains_key("s3"));
        assert!(!organize.session_folders.contains_key(""));
        assert_eq!(organize.tags, ["Work", "Bug", "Orphan"]);
        assert_eq!(
            organize.session_tags.get("s1").unwrap(),
            &vec!["Work".to_string(), "Bug".to_string()]
        );
        // 未注册的 mystery 丢掉后整条为空
        assert!(!organize.session_tags.contains_key("s2"));
        assert_eq!(
            organize.session_tags.get("s3").unwrap(),
            &vec!["Orphan".to_string()]
        );
        assert_eq!(
            organize.session_tags.get("s4").unwrap(),
            &vec!["Orphan".to_string()]
        );
    }

    #[test]
    fn sanitize_prunes_unregistered_and_unused_tags() {
        let raw = json!({
            "version": 1,
            "folders": [],
            "sessionFolders": {},
            "tags": ["Work", "Unused"],
            "sessionTags": {
                "s1": ["work", "NotInDictionary"],
                "s2": ["also-not"]
            }
        });
        let organize = sanitize(&raw);
        assert_eq!(organize.tags, ["Work"]);
        assert_eq!(
            organize.session_tags.get("s1").unwrap(),
            &vec!["Work".to_string()]
        );
        assert!(!organize.session_tags.contains_key("s2"));
    }

    #[test]
    fn create_rename_delete_folders_and_limits() {
        let temp = TempFile::new("folders");
        let mut store = open_store(&temp);

        let snapshot = store.create_folder("工作", None).unwrap();
        assert_eq!(snapshot.folders.len(), 1);
        let root_id = snapshot.folders[0].id.clone();
        assert_eq!(snapshot.folders[0].name, "工作");
        assert_eq!(snapshot.folders[0].parent_id, None);

        let snapshot = store.create_folder("子项", Some(&root_id)).unwrap();
        assert_eq!(snapshot.folders.len(), 2);
        let child_id = snapshot.folders[1].id.clone();
        assert_eq!(
            snapshot.folders[1].parent_id.as_deref(),
            Some(root_id.as_str())
        );

        // 同级重名（大小写不敏感）
        assert!(store.create_folder("工作", None).is_err());
        assert!(store.create_folder("子项", Some(&root_id)).is_err());
        store.create_folder("Work", None).unwrap();
        assert!(store.create_folder("work", None).is_err());
        // 空名 / 超长 / 父不存在
        assert!(store.create_folder("   ", None).is_err());
        assert!(store.create_folder(&"x".repeat(41), None).is_err());
        assert!(store.create_folder("ok", Some("missing")).is_err());

        // 重命名：允许改大小写同名的自己；不能和兄弟重名
        let snapshot = store.rename_folder(&child_id, "新名字").unwrap();
        let child = snapshot
            .folders
            .iter()
            .find(|folder| folder.id == child_id)
            .unwrap();
        assert_eq!(child.name, "新名字");
        let first_child = snapshot
            .folders
            .iter()
            .find(|folder| {
                folder.id != root_id && folder.parent_id.as_deref() == Some(root_id.as_str())
            })
            .unwrap();
        assert_eq!(first_child.id, child_id);
        let snapshot = store.rename_folder(&child_id, "子项").unwrap();
        assert!(snapshot
            .folders
            .iter()
            .any(|f| f.id == child_id && f.name == "子项"));
        assert!(store.rename_folder("missing", "x").is_err());

        // 归属后删父级：递归删除分支、清归属，会话标签不动
        store.assign_session_folder("s1", Some(&child_id)).unwrap();
        store.set_session_tags("s1", &["工作".to_string()]).unwrap();
        let snapshot = store.delete_folder(&root_id).unwrap();
        assert!(!snapshot.folders.iter().any(|f| f.id == root_id));
        assert!(!snapshot.folders.iter().any(|f| f.id == child_id));
        assert!(snapshot.session_folders.is_empty());
        assert_eq!(
            snapshot.session_tags.get("s1").unwrap(),
            &vec!["工作".to_string()]
        );
        assert!(store.delete_folder(&root_id).is_err());
    }

    #[test]
    fn folder_depth_and_count_limits() {
        let temp = TempFile::new("limits");
        let mut store = open_store(&temp);

        let root = store.create_folder("root", None).unwrap().folders[0]
            .id
            .clone();
        let mut parent = root.clone();
        for level in 1..=4 {
            let snapshot = store
                .create_folder(&format!("level{level}"), Some(&parent))
                .unwrap();
            parent = snapshot
                .folders
                .iter()
                .find(|folder| folder.name == format!("level{level}"))
                .unwrap()
                .id
                .clone();
        }
        // 第 6 层（深度 5）拒绝
        assert!(store.create_folder("level5", Some(&parent)).is_err());

        let temp = TempFile::new("count");
        let mut store = open_store(&temp);
        for index in 0..MAX_FOLDERS {
            store.create_folder(&format!("f{index}"), None).unwrap();
        }
        assert!(store.create_folder("overflow", None).is_err());
        assert_eq!(store.get().folders.len(), MAX_FOLDERS);
    }

    #[test]
    fn move_folder_reorders_reparents_and_rejects_invalid_moves() {
        let temp = TempFile::new("move-folder");
        let mut store = open_store(&temp);
        let mut make = |name: &str, parent: Option<&str>, store: &mut SidebarOrganizeStore| {
            store
                .create_folder(name, parent)
                .unwrap()
                .folders
                .iter()
                .rev()
                .find(|folder| folder.name == name)
                .unwrap()
                .id
                .clone()
        };
        let a = make("A", None, &mut store);
        let b = make("B", None, &mut store);
        let a1 = make("A1", Some(&a), &mut store);
        let a1x = make("A1X", Some(&a1), &mut store);
        let b1 = make("B1", Some(&b), &mut store);
        let siblings = |folders: &[SemanticFolder], parent: Option<&str>| -> Vec<String> {
            folders
                .iter()
                .filter(|folder| folder.parent_id.as_deref() == parent)
                .map(|folder| folder.name.clone())
                .collect()
        };

        // 根级排序：B 拖到 A 前面。
        let snapshot = store.move_folder(&b, None, Some(&a)).unwrap();
        assert_eq!(siblings(&snapshot.folders, None), ["B", "A"]);
        // A 还在 A1（A1X 的父级）上面时，不能把自己移进自己或后代。
        assert!(store.move_folder(&a, Some(&a), None).is_err());
        assert!(store.move_folder(&a, Some(&a1), None).is_err());

        // 嵌套子树（A1 -> A1X）整体移到 B 里，插到 B1 前。
        let snapshot = store.move_folder(&a1, Some(&b), Some(&b1)).unwrap();
        assert_eq!(
            snapshot
                .folders
                .iter()
                .find(|f| f.id == a1)
                .unwrap()
                .parent_id
                .as_deref(),
            Some(b.as_str())
        );
        assert_eq!(
            snapshot
                .folders
                .iter()
                .find(|f| f.id == a1x)
                .unwrap()
                .parent_id
                .as_deref(),
            Some(a1.as_str())
        );
        assert_eq!(siblings(&snapshot.folders, Some(&b)), ["A1", "B1"]);

        // 同级内改顺序：A1 移到 B1 后面。
        let snapshot = store.move_folder(&a1, Some(&b), None).unwrap();
        assert_eq!(siblings(&snapshot.folders, Some(&b)), ["B1", "A1"]);

        // 移到根级最后：B1 从 B 里拖出来。
        let snapshot = store.move_folder(&b1, None, None).unwrap();
        assert_eq!(siblings(&snapshot.folders, None), ["B", "A", "B1"]);
        assert_eq!(siblings(&snapshot.folders, Some(&b)), ["A1"]);

        // 不能移进自己 / 后代；不能超深；目标同级重名 / 目标层级不对 / 自身前后都拒绝。
        assert!(store.move_folder(&a1, Some(&a1), None).is_err());
        assert!(store.move_folder(&a1, Some(&a1x), None).is_err());
        let c = make("C", None, &mut store);
        let c1 = make("C1", Some(&c), &mut store);
        let c2 = make("C2", Some(&c1), &mut store);
        let c3 = make("C3", Some(&c2), &mut store);
        // A1 子树高度 1，挂在深度 3 的 C3 下会到第 6 层（深度 5 > 4）。
        assert!(store.move_folder(&a1, Some(&c3), None).is_err());
        let dup = make("A1", None, &mut store);
        assert!(store.move_folder(&a1, None, Some(&dup)).is_err());
        assert!(store.move_folder(&a1, Some(&b), Some(&a)).is_err());
        assert!(store.move_folder(&a1, Some(&b), Some(&a1)).is_err());
        assert!(store.move_folder("missing", None, None).is_err());

        // 改坏文件后重载一致；文件夹初始 A/B 仍存在，子树完整。
        assert_eq!(open_store(&temp).get(), store.get());
        let snapshot = store.get();
        assert!(snapshot.folders.iter().any(|f| f.id == a));
        assert!(snapshot.folders.iter().any(|f| f.id == b));
        assert!(snapshot.folders.iter().any(|f| f.id == a1x));
    }

    #[test]
    fn assign_session_folder_roundtrip_and_errors() {
        let temp = TempFile::new("assign");
        let mut store = open_store(&temp);
        let folder_id = store.create_folder("工作", None).unwrap().folders[0]
            .id
            .clone();

        let snapshot = store.assign_session_folder("s1", Some(&folder_id)).unwrap();
        assert_eq!(
            snapshot.session_folders.get("s1").map(String::as_str),
            Some(folder_id.as_str())
        );
        let snapshot = store.assign_session_folder("s1", None).unwrap();
        assert!(!snapshot.session_folders.contains_key("s1"));
        assert!(store.assign_session_folder("s1", Some("missing")).is_err());
        assert!(store.assign_session_folder("", Some(&folder_id)).is_err());
        assert!(store
            .assign_session_folder(&"x".repeat(201), Some(&folder_id))
            .is_err());
    }

    #[test]
    fn move_session_with_order_cleans_old_group_and_persists() {
        let temp = TempFile::new("move-session");
        let mut store = open_store(&temp);
        let work = store.create_folder("工作", None).unwrap().folders[0]
            .id
            .clone();
        let docs = store.create_folder("文档", None).unwrap().folders[1]
            .id
            .clone();
        store.assign_session_folder("s1", Some(&work)).unwrap();
        store.assign_session_folder("s2", Some(&work)).unwrap();
        store
            .set_item_order(
                &format!("semantic:{work}"),
                &["sid:s1".into(), "sid:s2".into()],
            )
            .unwrap();
        store.assign_session_folder("s3", Some(&docs)).unwrap();
        store
            .set_item_order(&format!("semantic:{docs}"), &["sid:s3".into()])
            .unwrap();

        // 跨文件夹：归属改了，目标顺序去重写入，旧分组清掉 s1 并保留 s2。
        let snapshot = store
            .move_session_with_order(
                "s1",
                Some(&docs),
                &["sid:s1".into(), "sid:s3".into(), "sid:s1".into()],
            )
            .unwrap();
        assert_eq!(
            snapshot.session_folders.get("s1").map(String::as_str),
            Some(docs.as_str())
        );
        assert_eq!(
            snapshot
                .item_order
                .get(&format!("semantic:{docs}"))
                .unwrap(),
            &vec!["sid:s1".to_string(), "sid:s3".to_string()]
        );
        assert_eq!(
            snapshot
                .item_order
                .get(&format!("semantic:{work}"))
                .unwrap(),
            &vec!["sid:s2".to_string()]
        );

        // 移回未分类：旧文件夹分组移除空组，未分类组写顺序。
        let snapshot = store
            .move_session_with_order("s1", None, &["sid:s1".into()])
            .unwrap();
        assert!(!snapshot.session_folders.contains_key("s1"));
        assert_eq!(
            snapshot.item_order.get("semantic:__uncategorized").unwrap(),
            &vec!["sid:s1".to_string()]
        );
        assert_eq!(
            snapshot
                .item_order
                .get(&format!("semantic:{docs}"))
                .unwrap(),
            &vec!["sid:s3".to_string()]
        );

        // 再从空未分类组移回文件夹：未分类空组删掉。
        let snapshot = store
            .move_session_with_order("s1", Some(&work), &["sid:s1".into()])
            .unwrap();
        assert_eq!(
            snapshot.session_folders.get("s1").map(String::as_str),
            Some(work.as_str())
        );
        assert!(!snapshot.item_order.contains_key("semantic:__uncategorized"));
        assert_eq!(
            snapshot
                .item_order
                .get(&format!("semantic:{work}"))
                .unwrap(),
            &vec!["sid:s1".to_string()]
        );

        assert!(store
            .move_session_with_order("s1", Some("missing"), &["sid:s1".into()])
            .is_err());
        assert!(store.move_session_with_order("", Some(&work), &[]).is_err());
        assert!(store
            .move_session_with_order("s1", Some(&work), &["".into()])
            .is_err());
        assert_eq!(open_store(&temp).get(), store.get());
    }

    #[test]
    fn set_session_tags_normalizes_dedupes_and_prunes_unused() {
        let temp = TempFile::new("tags");
        let mut store = open_store(&temp);

        let snapshot = store
            .set_session_tags(
                "s1",
                &[
                    " #工作 ".to_string(),
                    "bug  report".to_string(),
                    "BUG REPORT".to_string(),
                    "   ".to_string(),
                    "#".to_string(),
                ],
            )
            .unwrap();
        assert_eq!(snapshot.tags, ["工作", "bug report"]);
        assert_eq!(
            snapshot.session_tags.get("s1").unwrap(),
            &vec!["工作".to_string(), "bug report".to_string()]
        );

        // 忽略大小写复用已有标签显示写法
        let snapshot = store.set_session_tags("s2", &["WORK".to_string()]).unwrap();
        assert_eq!(snapshot.tags, ["工作", "bug report", "WORK"]);
        let snapshot = store.set_session_tags("s3", &["work".to_string()]).unwrap();
        assert_eq!(
            snapshot.session_tags.get("s3").unwrap(),
            &vec!["WORK".to_string()]
        );
        assert_eq!(snapshot.tags, ["工作", "bug report", "WORK"]);

        // 最后一个使用者移除标签后自动从字典和列表清理
        let snapshot = store
            .set_session_tags("s1", &["#工 作".to_string()])
            .unwrap();
        assert_eq!(snapshot.tags, ["WORK", "工 作"]);
        assert_eq!(
            snapshot.session_tags.get("s1").unwrap(),
            &vec!["工 作".to_string()]
        );

        // 空标签清掉该会话条目（并清理只由它使用的字典项）
        let snapshot = store.set_session_tags("s2", &[]).unwrap();
        assert!(!snapshot.session_tags.contains_key("s2"));
        let snapshot = store.set_session_tags("s3", &[]).unwrap();
        assert!(snapshot.tags.iter().all(|tag| tag != "WORK"));
        assert_eq!(snapshot.tags, ["工 作"]);

        // 每会话最多 20 个
        let many: Vec<String> = (0..21).map(|index| format!("t{index}")).collect();
        assert!(store.set_session_tags("s1", &many).is_err());
        let twenty: Vec<String> = (0..20).map(|index| format!("t{index}")).collect();
        assert!(store.set_session_tags("s1", &twenty).is_ok());

        // 单个标签最多 32 个 UTF-16 码元（去 # 后算）
        let thirty_two = format!("#{}", "x".repeat(32));
        assert!(store.set_session_tags("s1", &[thirty_two]).is_ok());
        assert!(store
            .set_session_tags("s1", &[format!("#{}", "x".repeat(33))])
            .is_err());
        assert!(store.set_session_tags("s1", &["界".repeat(33)]).is_err());
        assert!(store.set_session_tags("s1", &["😀".repeat(16)]).is_ok());
        assert!(store.set_session_tags("s1", &["😀".repeat(17)]).is_err());
    }

    #[test]
    fn tag_dictionary_limit_is_enforced_without_writing() {
        let temp = TempFile::new("taglimit");
        let folders: Vec<Value> = Vec::new();
        let tags: Vec<String> = (0..MAX_TAGS).map(|index| format!("tag{index}")).collect();
        let mut session_tags = serde_json::Map::new();
        for session in 0..10 {
            let list: Vec<String> = (0..20)
                .map(|offset| format!("tag{}", session * 20 + offset))
                .collect();
            session_tags.insert(format!("s{session}"), json!(list));
        }
        let raw = json!({
            "version": 1,
            "folders": folders,
            "sessionFolders": {},
            "tags": tags,
            "sessionTags": session_tags
        });
        std::fs::write(&temp.file, serde_json::to_string(&raw).unwrap()).unwrap();
        let mut store = open_store(&temp);
        let before = store.get();
        assert_eq!(before.tags.len(), MAX_TAGS);
        let error = store
            .set_session_tags("new-session", &["brand-new".to_string()])
            .unwrap_err();
        assert!(error.contains("上限"));
        assert_eq!(store.get(), before);
    }

    #[test]
    fn inherit_tags_only_once_and_then_independent() {
        let temp = TempFile::new("inherit");
        let mut store = open_store(&temp);
        store
            .set_session_tags("parent", &["工作".to_string(), "bug".to_string()])
            .unwrap();

        // 源没有标签不改
        store.inherit_tags("missing", "child").unwrap();
        assert!(!store.get().session_tags.contains_key("child"));

        // 先继承
        store.inherit_tags("parent", "child").unwrap();
        let snapshot = store.get();
        assert_eq!(
            snapshot.session_tags.get("child").unwrap(),
            &vec!["工作".to_string(), "bug".to_string()]
        );

        // 目标已有不同条目：不覆盖
        store
            .set_session_tags("child2", &["other".to_string()])
            .unwrap();
        store.inherit_tags("parent", "child2").unwrap();
        assert_eq!(
            store.get().session_tags.get("child2").unwrap(),
            &vec!["other".to_string()]
        );

        // 目标已有空条目：不覆盖
        store
            .value
            .session_tags
            .insert("empty-child".into(), Vec::new());
        store.inherit_tags("parent", "empty-child").unwrap();
        assert_eq!(
            store.get().session_tags.get("empty-child").unwrap(),
            &Vec::<String>::new()
        );

        // 源改标签后子会话独立，不跟着变
        store
            .set_session_tags("parent", &["new".to_string()])
            .unwrap();
        let snapshot = store.get();
        assert_eq!(
            snapshot.session_tags.get("parent").unwrap(),
            &vec!["new".to_string()]
        );
        assert_eq!(
            snapshot.session_tags.get("child").unwrap(),
            &vec!["工作".to_string(), "bug".to_string()]
        );

        // 同会话不处理
        store.inherit_tags("parent", "parent").unwrap();
        assert_eq!(
            store.get().session_tags.get("parent").unwrap(),
            &vec!["new".to_string()]
        );
    }

    #[test]
    fn prune_sessions_removes_missing_and_only_writes_when_changed() {
        let temp = TempFile::new("prune");
        let mut store = open_store(&temp);
        let folder_id = store.create_folder("工作", None).unwrap().folders[0]
            .id
            .clone();
        store.assign_session_folder("s1", Some(&folder_id)).unwrap();
        store.assign_session_folder("s2", Some(&folder_id)).unwrap();
        store.set_session_tags("s1", &["keep".to_string()]).unwrap();
        store.set_session_tags("s2", &["gone".to_string()]).unwrap();
        store
            .set_item_order(
                &format!("semantic:{folder_id}"),
                &["sid:s1".to_string(), "sid:s2".to_string()],
            )
            .unwrap();

        // 无变化不写盘：在文件里放哨兵内容，调用后应原样保留
        std::fs::write(&temp.file, "sentinel").unwrap();
        let before = store.get();
        let all: HashSet<String> = ["s1", "s2"].iter().map(|id| id.to_string()).collect();
        store.prune_sessions(&all).unwrap();
        assert_eq!(store.get(), before);
        assert_eq!(std::fs::read_to_string(&temp.file).unwrap(), "sentinel");

        // s2 缺失：删归属和标签，其独有标签 removed；s1 保留
        let existing: HashSet<String> = ["s1"].iter().map(|id| id.to_string()).collect();
        store.prune_sessions(&existing).unwrap();
        let snapshot = store.get();
        assert_eq!(
            snapshot.session_folders.get("s1").map(String::as_str),
            Some(folder_id.as_str())
        );
        assert!(!snapshot.session_folders.contains_key("s2"));
        assert!(snapshot.session_tags.contains_key("s1"));
        assert!(!snapshot.session_tags.contains_key("s2"));
        assert_eq!(snapshot.tags, ["keep"]);
        assert_eq!(
            snapshot
                .item_order
                .get(&format!("semantic:{folder_id}"))
                .unwrap(),
            &vec!["sid:s1".to_string()]
        );

        // 写盘后的文件能重新加载出同样的状态
        let reloaded = open_store(&temp).get();
        assert_eq!(reloaded, snapshot);
    }

    #[test]
    fn set_item_order_sanitizes_and_delete_folder_cleans_group() {
        let temp = TempFile::new("item-order");
        let mut store = open_store(&temp);
        let folder_id = store.create_folder("工作", None).unwrap().folders[0]
            .id
            .clone();
        let group = format!("semantic:{folder_id}");
        let snapshot = store
            .set_item_order(&group, &["sid:a".into(), "sid:b".into(), "sid:a".into()])
            .unwrap();
        assert_eq!(
            snapshot.item_order.get(&group).unwrap(),
            &vec!["sid:a".to_string(), "sid:b".to_string()]
        );
        // 空顺序 = 删除该组记录
        let snapshot = store.set_item_order(&group, &[]).unwrap();
        assert!(!snapshot.item_order.contains_key(&group));

        store
            .set_item_order("tags:all", &["sid:a".into(), "sid:b".into()])
            .unwrap();
        let snapshot = store.delete_folder(&folder_id).unwrap();
        assert!(snapshot.item_order.get("tags:all").is_some());
        assert!(store.set_item_order("", &["sid:a".into()]).is_err());
        assert!(store.set_item_order("tags:all", &["".into()]).is_err());

        let raw = json!({
            "version": 1,
            "folders": [],
            "itemOrder": {
                "tags:all": ["sid:a", "sid:a", "", 5],
                "": ["sid:b"],
                "p:x": "not-array",
            }
        });
        let sanitized = sanitize(&raw);
        assert_eq!(
            sanitized.item_order.get("tags:all").unwrap(),
            &vec!["sid:a".to_string()]
        );
        assert!(!sanitized.item_order.contains_key(""));
        assert!(!sanitized.item_order.contains_key("p:x"));
        let reloaded = open_store(&temp).get();
        assert_eq!(reloaded, store.get());
    }

    #[test]
    fn write_failure_rolls_back_memory() {
        let temp = TempFile::new("rollback");
        let mut store = open_store(&temp);
        let before = store.create_folder("ok", None).unwrap();
        assert_eq!(store.get(), before);

        // 把元数据路径换成目录：写盘失败，内存不变
        std::fs::remove_file(&temp.file).unwrap();
        std::fs::create_dir(&temp.file).unwrap();
        let error = store.create_folder("新文件夹", None).unwrap_err();
        assert!(error.contains("失败"));
        assert_eq!(store.get(), before);
        assert!(store.delete_folder(&before.folders[0].id).is_err());
        assert_eq!(store.get(), before);
    }

    #[test]
    fn dispatch_arg_validation() {
        assert_eq!(parse_id(&json!("abc"), "sessionId").unwrap(), "abc");
        assert!(parse_id(&json!(""), "sessionId").is_err());
        assert!(parse_id(&json!(42), "sessionId").is_err());
        assert!(parse_id(&json!("x".repeat(201)), "sessionId").is_err());
        assert!(parse_id(&json!("😀".repeat(100)), "sessionId").is_ok());
        assert!(parse_id(&json!("😀".repeat(101)), "sessionId").is_err());
        assert_eq!(parse_optional_id(&Value::Null, "folderId").unwrap(), None);
        assert_eq!(
            parse_optional_id(&json!("f"), "folderId").unwrap(),
            Some("f".into())
        );
        assert!(parse_optional_id(&json!(""), "folderId").is_err());
        assert_eq!(
            parse_tags(&json!(["a", "b"])).unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
        assert!(parse_tags(&json!("a")).is_err());
        assert!(parse_tags(&json!(["a", 1])).is_err());
        assert!(parse_tags(&Value::Null).is_err());
    }
}
