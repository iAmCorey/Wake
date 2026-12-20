//! 会话正文的块间距(2026-12-17 定稿,用户反馈"太挤"):间距表示关系远近,不再是每条消息上下
//! 各 8 的统一间距。**只有这一处**按"前一块种类 → 这一块种类"定距离,常量都在下面;各组件里
//! 不再自带上下 margin。
//!
//! 块跨 `msg_list` 的几个列表项时,距离算在后一项的顶上,前一项底下不留(免得叠加);一项里
//! 的几块(思考行、正文、工具段)用同一个函数排。折叠 / 展开改变一项最后一块的种类(行 ↔ 清单)
//! 时,下一项的顶距跟着变,所以要连下一项一起重测(`remeasure_from`)。
//!
//! 数值是两块之间的盒距,与稿子(app.css 的 `.sp`)同一套;正文行高(1.9)比稿子(1.8)高出的那点
//! 落在 0.65px 以内,不另扣

use super::*;

/// 正文里一块可见内容的种类
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Block {
    /// 用户的提问气泡
    User,
    /// 助手正文(含随正文的图片)
    Text,
    /// 一行灰字:工具段、思考、隐藏的系统内容收起时
    Line,
    /// 行下面展开的东西:工具清单、思考原文、隐藏内容的框
    List,
    /// 居中小胶囊(上下文压缩、System 消息)
    Pill,
}

/// 会话第一块距顶
pub(super) const TOP: Zpx = Zpx(24.);
/// 最后一块距底(比原来的 24 略大)
pub(super) const BOTTOM: Zpx = Zpx(32.);
/// 上一轮结束 → 用户新提问
const NEW_TURN: Zpx = Zpx(36.);
/// 用户提问 → 回答的第一块
const AFTER_PROMPT: Zpx = Zpx(20.);
/// 正文 ↔ 工具行 / 思考行(默认)
const TEXT_AND_LINE: Zpx = Zpx(16.);
/// 相邻的工具行、思考行、隐藏内容行
const LINE_AND_LINE: Zpx = Zpx(10.);
/// 行 → 它展开的清单
pub(super) const LINE_TO_LIST: Zpx = Zpx(10.);
/// 展开的清单 → 后面的正文
const LIST_TO_TEXT: Zpx = Zpx(18.);
/// 同一条回答里的段落(正文里的 Markdown 段落、相邻的几条正文、正文与图片)
pub(super) const PARAGRAPH: Zpx = Zpx(12.);

/// Markdown 段落间距(TextView 按 rem 收;rem = 14px × 缩放,见 theme.rs)
pub(super) fn paragraph_gap() -> gpui::Rems {
    gpui::rems(PARAGRAPH.0 / 14.)
}

/// 两块之间的距离。`prev` 为 None = 这是会话的第一块
pub(super) fn gap(prev: Option<Block>, next: Block) -> Pixels {
    use Block::*;
    let z = match (prev, next) {
        (None, _) => TOP,
        (Some(User), User) => AFTER_PROMPT,
        (Some(_), User) => NEW_TURN,
        (Some(User), _) => AFTER_PROMPT,
        (Some(Line), List) => LINE_TO_LIST,
        (Some(Line), Line) => LINE_AND_LINE,
        (Some(List), Line) => TEXT_AND_LINE,
        (Some(List), _) => LIST_TO_TEXT,
        (Some(Text), Text) => PARAGRAPH,
        _ => TEXT_AND_LINE,
    };
    z.get()
}

/// 每一行(消息)在正文里看不看得见,以及前后最近的可见行。可见性只看数据(只有思考的中间事件、
/// 并进前面一簇的纯工具消息、连续隐藏内容的非首条都不画),与折叠状态无关,加载时算一次
#[derive(Default)]
pub(super) struct RowLinks {
    prev: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    first: Option<usize>,
    last: Option<usize>,
}

impl RowLinks {
    pub(super) fn build(
        transcript: &[TranscriptMessage],
        images: &[Vec<ImageSlot>],
        tools: &tools::ToolIndex,
    ) -> Self {
        let n = transcript.len();
        let visible: Vec<bool> = (0..n)
            .map(|ix| row_visible(transcript, images, tools, ix))
            .collect();
        let mut prev = vec![None; n];
        let mut last = None;
        for ix in 0..n {
            prev[ix] = last;
            if visible[ix] {
                last = Some(ix);
            }
        }
        let mut next = vec![None; n];
        let mut following = None;
        for ix in (0..n).rev() {
            next[ix] = following;
            if visible[ix] {
                following = Some(ix);
            }
        }
        let first = visible.iter().position(|v| *v);
        Self {
            prev,
            next,
            first,
            last,
        }
    }

    pub(super) fn prev(&self, ix: usize) -> Option<usize> {
        self.prev.get(ix).copied().flatten()
    }

    pub(super) fn next(&self, ix: usize) -> Option<usize> {
        self.next.get(ix).copied().flatten()
    }

    pub(super) fn is_last(&self, ix: usize) -> bool {
        self.last == Some(ix)
    }

    /// 第一条看得见的行:它上面画"对话开始"的标记
    pub(super) fn is_first(&self, ix: usize) -> bool {
        self.first == Some(ix)
    }
}

/// 与 `render_msg_row` 的跳过条件一致
fn row_visible(
    transcript: &[TranscriptMessage],
    images: &[Vec<ImageSlot>],
    tools: &tools::ToolIndex,
    ix: usize,
) -> bool {
    let m = &transcript[ix];
    let no_shots = images.get(ix).is_none_or(Vec::is_empty);
    if matches!(m.role, MessageRole::Assistant)
        && m.text.is_empty()
        && m.tool_calls.is_empty()
        && m.thinking.is_some()
        && no_shots
    {
        return false;
    }
    if tools.owner_of(ix).is_some() {
        return false;
    }
    !(m.kind == MessageKind::Meta && hidden_run_start(transcript, ix) < ix)
}

impl DetailState {
    /// 一行(可见的)第一块与最后一块的种类;展开状态决定最后是行还是清单
    pub(super) fn row_blocks(&self, ix: usize) -> Option<(Block, Block)> {
        let m = self.transcript.get(ix)?;
        if m.kind == MessageKind::Meta {
            let last = if self.expanded_hidden.contains(&ix) {
                Block::List
            } else {
                Block::Line
            };
            return Some((Block::Line, last));
        }
        if m.kind == MessageKind::CompactSummary {
            return Some((Block::Pill, Block::Pill));
        }
        match m.role {
            MessageRole::User => Some((Block::User, Block::User)),
            MessageRole::System => Some((Block::Pill, Block::Pill)),
            MessageRole::Assistant => {
                let mut blocks: Vec<Block> = Vec::with_capacity(4);
                if m.thinking.is_some() {
                    blocks.push(Block::Line);
                    if self.expanded_thinking.contains(&ix) {
                        blocks.push(Block::List);
                    }
                }
                if !m.text.trim().is_empty() || self.images.get(ix).is_some_and(|s| !s.is_empty()) {
                    blocks.push(Block::Text);
                }
                if self.tools.run(ix).is_some() {
                    blocks.push(Block::Line);
                    if self.expanded_tools.contains(&ix) {
                        blocks.push(Block::List);
                    }
                }
                Some((
                    *blocks.first().unwrap_or(&Block::Text),
                    *blocks.last().unwrap_or(&Block::Text),
                ))
            }
        }
    }

    /// 这一行的顶距:前一可见行的最后一块 → 这一行的第一块
    pub(super) fn row_top_gap(&self, ix: usize) -> Pixels {
        let first = self.row_blocks(ix).map_or(Block::Text, |(first, _)| first);
        let prev = self
            .links
            .prev(ix)
            .and_then(|p| self.row_blocks(p))
            .map(|(_, last)| last);
        gap(prev, first)
    }

    /// 折叠 / 展开之后重测这一行,连同下一可见行(它的顶距可能跟着变)。用 `remeasure_items`
    /// 不用等长的 splice:splice 会把落在段内的滚动锚点归零,在一大簇工具调用的中下部展开一行,
    /// 视口就跳回簇头(Codex review 2026-12-20)
    pub(super) fn remeasure_from(&self, ix: usize) {
        let total = self.transcript.len();
        let end = (self.links.next(ix).unwrap_or(ix) + 1)
            .min(total)
            .max(ix + 1);
        self.msg_list.remeasure_items(ix..end);
    }
}

#[cfg(test)]
mod tests {
    use super::{gap, Block};

    #[test]
    fn distances_follow_how_close_the_blocks_are() {
        let px = |prev: Option<Block>, next| f32::from(gap(prev, next));
        // 用 1.0 缩放算:新一轮 36 > 问答之间 20 > 正文与工具 16 > 工具之间 10
        assert_eq!(px(None, Block::User), 24.);
        assert_eq!(px(Some(Block::Text), Block::User), 36.);
        assert_eq!(px(Some(Block::User), Block::Text), 20.);
        assert_eq!(px(Some(Block::Text), Block::Line), 16.);
        assert_eq!(px(Some(Block::Line), Block::Line), 10.);
        assert_eq!(px(Some(Block::Line), Block::List), 10.);
        assert_eq!(px(Some(Block::List), Block::Text), 18.);
        assert_eq!(px(Some(Block::List), Block::Line), 16.);
        assert_eq!(px(Some(Block::Text), Block::Text), 12.);
    }
}
