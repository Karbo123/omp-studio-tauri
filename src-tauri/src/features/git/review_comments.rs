// 把攒下的评审评论格式化成发给 agent 的一条用户消息（docs/architecture/review-comments.md：宿主自己格式化，`文件:行范围`）。
// 按文件第一次出现的顺序分组，同一文件内按起始行排序；多行评论正文的续行缩进，保持编号清晰。
use std::collections::HashMap;

use super::validate::ReviewComment;

pub fn format_review_comments(comments: &[ReviewComment], locale: &str) -> Result<String, String> {
    if comments.is_empty() {
        return Err("no review comments to format".into());
    }
    let mut file_order: HashMap<&str, usize> = HashMap::new();
    for comment in comments {
        if !file_order.contains_key(comment.file.as_str()) {
            let next = file_order.len();
            file_order.insert(comment.file.as_str(), next);
        }
    }
    let mut sorted: Vec<(usize, &ReviewComment)> = comments.iter().enumerate().collect();
    sorted.sort_by(|(left_at, left), (right_at, right)| {
        let left_file = file_order.get(left.file.as_str()).copied().unwrap_or(0);
        let right_file = file_order.get(right.file.as_str()).copied().unwrap_or(0);
        left_file
            .cmp(&right_file)
            .then_with(|| left.start_line.cmp(&right.start_line))
            .then_with(|| left_at.cmp(right_at))
    });
    let zh = locale == "zh-CN";
    let mut lines = vec![
        if zh {
            "请按下面的评审意见修改代码："
        } else {
            "Please address these review comments:"
        }
        .to_string(),
        String::new(),
    ];
    for (index, (_, comment)) in sorted.iter().enumerate() {
        let range = if comment.start_line == comment.end_line {
            format!("{}", comment.start_line)
        } else {
            format!("{}-{}", comment.start_line, comment.end_line)
        };
        let side = if comment.side == "old" {
            if zh {
                "（旧版本的行）"
            } else {
                " (old version lines)"
            }
        } else {
            ""
        };
        let body = comment.body.trim();
        let mut body_lines = body.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line));
        let first = body_lines.next().unwrap_or("");
        lines.push(format!(
            "{}. {}:{}{}",
            index + 1,
            comment.file,
            range,
            side
        ));
        lines.push(format!("   {first}"));
        for line in body_lines {
            lines.push(if line.is_empty() {
                String::new()
            } else {
                format!("   {line}")
            });
        }
        lines.push(String::new());
    }
    Ok(lines.join("\n").trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(
        file: &str,
        start_line: i64,
        end_line: i64,
        body: &str,
        side: &str,
    ) -> ReviewComment {
        ReviewComment {
            file: file.to_string(),
            start_line,
            end_line,
            side: side.to_string(),
            body: body.to_string(),
        }
    }

    #[test]
    fn formats_like_the_renderer() {
        let text = format_review_comments(
            &[
                comment("src/b 文件.ts", 30, 30, "后面的", "new"),
                comment("calc.js", 12, 16, "把 mul 改名\n并更新调用处", "new"),
                comment("src/b 文件.ts", 2, 4, "前面的", "old"),
            ],
            "zh-CN",
        )
        .unwrap();
        assert_eq!(
            text,
            [
                "请按下面的评审意见修改代码：",
                "",
                "1. src/b 文件.ts:2-4（旧版本的行）",
                "   前面的",
                "",
                "2. src/b 文件.ts:30",
                "   后面的",
                "",
                "3. calc.js:12-16",
                "   把 mul 改名",
                "   并更新调用处",
            ]
            .join("\n")
        );
    }

    #[test]
    fn english_heading_and_empty_body_rejected() {
        assert_eq!(
            format_review_comments(&[comment("a.ts", 1, 1, "x", "old")], "en").unwrap(),
            "Please address these review comments:\n\n1. a.ts:1 (old version lines)\n   x"
        );
        assert!(format_review_comments(&[], "en").is_err());
    }

    #[test]
    fn crlf_bodies_and_blank_continuation_lines() {
        let text = format_review_comments(&[comment("a.ts", 1, 2, "一\r\n\r\n二\r\n", "new")], "en")
            .unwrap();
        assert_eq!(
            text,
            "Please address these review comments:\n\n1. a.ts:1-2\n   一\n\n   二"
        );
    }
}
