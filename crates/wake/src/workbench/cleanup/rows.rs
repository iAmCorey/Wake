//! Both availability states use the same two-line row and column layout.
use super::*;

fn reason_label(reason: &str) -> &str {
    match reason {
        "This source does not support independent file cleanup"
        | "No independently owned files" => t("Individual cleanup unsupported"),
        "Remote sessions are read-only" | "Remote mirrors are read-only" => t("Remote · read-only"),
        "Shared cleanup target" | "Target also contains another session" => {
            t("Shared session files")
        }
        "Source file is missing" => t("Source file missing"),
        "Source is not enabled" => t("Source disabled"),
        "Network locations cannot be moved to the Recycle Bin" => t("Network location"),
        "This location does not support safe recycling" => t("Recycling unavailable"),
        "Parent session is unavailable" | "Session tree contains a cycle" => {
            t("Session tree unverified")
        }
        "Symbolic links are not supported"
        | "Shared hard links are not supported"
        | "Source path contains links or is not absolute"
        | "Source is outside the enabled location"
        | "Cleanup target is outside the source location" => t("File ownership unverified"),
        "Session has unrecognized content" => t("Unrecognized session format"),
        _ => unavailable_reason(reason),
    }
}

impl Workbench {
    /// 一行候选(2026-12-19 用户定):三页共用的行组件(`row_pad_*`、`row_title`、`row_meta`),前面
    /// 一个勾选框。点勾选框只切换勾选,点行的其它地方只预览(不改勾选);勾上的行底 = 列表悬停灰,
    /// 正在预览的行底 = 列表选中灰。不可用的行、子会话数、收藏 / 置顶标记与提示照旧,只是不再套胶囊
    pub(super) fn render_cleanup_row(
        &self,
        ix: usize,
        date_field: TimeField,
        cx: &Context<Self>,
    ) -> AnyElement {
        let item = &self.cleanup.shown[ix];
        let meta = item.session();
        let candidate = item.candidate();
        let (members, reason) = match item {
            CleanupEntry::Available(c) => (&c.sessions, None),
            CleanupEntry::Unavailable(item) => (&item.sessions, Some(item.reason.as_str())),
        };
        let selectable = candidate.is_some();
        let theme = cx.theme();
        let key = meta.key.clone();
        let row_id = SharedString::from(format!("cleanup-{key}"));
        let preview_key = key.clone();
        let keyboard_key = key.clone();
        let checked = selectable && self.cleanup.selected.contains(&key);
        let previewing =
            self.cleanup.preview_open && self.detail.as_ref().is_some_and(|d| d.meta.key == key);
        let disabled = !selectable || self.cleanup.busy || self.cleanup.loading;
        let source = format!("{} · {}", meta.agent.display_name(), meta.project_name);
        let date = match date_field {
            TimeField::Created => meta.created_at,
            TimeField::Updated => item.updated_at(),
        };
        let starred = members.iter().any(|s| s.favorite);
        let pinned = members.iter().any(|s| s.pinned);
        let hover = theme.sidebar;
        let right = format!(
            "{} · {}",
            if date > 0 {
                smart_time(date)
            } else {
                "—".into()
            },
            candidate
                .map(|c| bytes(c.bytes))
                .unwrap_or_else(|| "—".into())
        );
        let dates = format!(
            "{} · {}\n{} · {}",
            t("Date created"),
            abs_date(meta.created_at),
            t("Date updated"),
            abs_date(item.updated_at())
        );
        let right_tip: SharedString = if selectable {
            dates.into()
        } else {
            format!("{dates}\n{}", t("File size unavailable")).into()
        };
        // 勾选框的点击区(比框大一圈,方便点),只切换勾选
        let check = div()
            .id(("cleanup-check", ix))
            .flex_shrink_0()
            .p(zpx(3.))
            .m(zpx(-3.))
            .when(!disabled, |b| b.cursor_pointer())
            .when_some(reason, |b, reason| {
                let tip = unavailable_reason(reason).to_owned();
                b.tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if disabled {
                    return;
                }
                toggle_expanded_row(&mut this.cleanup.selected, key.clone());
                cx.notify();
            }))
            .child(check_box(checked, disabled, theme));
        let title_row = h_flex()
            .min_w_0()
            .gap(zpx(6.))
            .child(
                row_title(
                    ("cleanup-title", ix),
                    &meta.title,
                    Zpx(super::shell::LIST_WIDTH.0 - 40.),
                    theme,
                )
                .flex_1(),
            )
            .when(pinned, |row| {
                row.child(
                    div()
                        .id(("cleanup-pinned", ix))
                        .flex_shrink_0()
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(t("Includes a pinned session"))
                                .build(window, cx)
                        })
                        .child(pin_mark(theme)),
                )
            })
            .when(starred, |row| {
                row.child(
                    div()
                        .id(("cleanup-starred", ix))
                        .flex_shrink_0()
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(t("Includes a starred session"))
                                .build(window, cx)
                        })
                        .child(star_mark()),
                )
            });
        let meta_row = row_meta(theme)
            .child(brand_img(meta.agent, ROW_BRAND, theme.mode.is_dark()))
            .child(
                row_meta_text(meta.project_name.clone())
                    .id(("cleanup-source", ix))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(source.clone()).build(window, cx)
                    }),
            )
            .when_some(reason, |row, reason| {
                let full_reason = unavailable_reason(reason).to_owned();
                row.child(
                    div()
                        .id(("cleanup-reason", ix))
                        .min_w_0()
                        .flex_shrink(1.)
                        .truncated_text(
                            reason_label(reason).to_owned(),
                            FONT_LABEL,
                            crate::ui::WIDE_LINE_MAX,
                        )
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(full_reason.clone())
                                .build(window, cx)
                        }),
                )
            })
            // 一起清理的子会话数:会话行同款的 "↳ N"(corner-down-right 11 + 数字,间距 3)。这里的数是
            // 这条候选的整棵树里根以外的条数——删它会连同它们一起清理,提示照实说
            .when(selectable && members.len() > 1, |row| {
                row.child(nested_count(
                    ("cleanup-nested", ix),
                    members.len() as i64 - 1,
                    |n| {
                        crate::tp!(
                            "Cleans up {} nested session with it",
                            "Cleans up {} nested sessions with it",
                            n
                        )
                    },
                ))
            })
            .child(div().flex_1())
            .child(
                div()
                    .id(("cleanup-date-size", ix))
                    .flex_shrink_0()
                    .child(right)
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(right_tip.clone()).build(window, cx)
                    }),
            );
        div()
            .w_full()
            .px(SPACE_SM)
            .child(
                h_flex()
                    .id(row_id)
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap(zpx(10.))
                    .rounded(theme.radius)
                    .px(row_pad_x())
                    .py(row_pad_y())
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .when(previewing, |row| row.bg(theme.list_active))
                    .when(!previewing && checked, |row| row.bg(hover))
                    .when(!previewing, |row| row.hover(move |s| s.bg(hover)))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                            this.show_cleanup_preview(&keyboard_key, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_cleanup_preview(&preview_key, window, cx);
                    }))
                    // 勾选框与标题首行对齐
                    .child(div().pt(zpx(1.5)).child(check))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(ROW_GAP)
                            .child(title_row)
                            .child(meta_row),
                    ),
            )
            .into_any_element()
    }
}
