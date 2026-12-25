//! 用量明细(usage 表)与"转录没了、数字留着"的往返测试:临时库、合成数据,不碰真实索引。
//!
//! 三件事各有一组:
//! - 写入:各行之和恒等于会话的合计,明细落在哪一格、记在哪个模型上;
//! - 时段:Insights 与年度总结按花掉的时间与当时的模型数;
//! - 保留:会话出库后数字怎么留、怎么不留、怎么不算两遍。

use std::collections::HashMap;

use chrono::TimeZone as _;
use wake_core::db::{Store, UsageRow};
use wake_core::models::*;

mod common;
use common::{meta, temp_store, unit};

/// 本地时间 2026 年某月某日某时某分 → epoch ms(Insights 按本地日分桶,测试也按本地时间造数)
fn at(month: u32, day: u32, hour: u32, minute: u32) -> i64 {
    chrono::Local
        .with_ymd_and_hms(2026, month, day, hour, minute, 0)
        .single()
        .expect("unambiguous local time")
        .timestamp_millis()
}

fn day(month: u32, day: u32) -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, month, day).unwrap()
}

fn prompt(seq: i64, ts: i64) -> IndexUnit {
    IndexUnit {
        timestamp: Some(ts),
        ..unit(seq, Role::User, &format!("prompt {seq}"))
    }
}

/// 一次调用:输入 `input`、输出 `output`,别的类别是 0
fn call(ts: i64, model: &str, input: i64, output: i64) -> UsageEvent {
    UsageEvent::new(
        Some(ts),
        Some(model),
        TokenKinds::exclusive(input, output, 0, 0),
    )
}

/// 一条会话:创建时间 `created`,合计取明细之和(`extra` 是明细之外来源另报的)
fn session(
    key: &str,
    agent: AgentId,
    created: i64,
    usage: &[UsageEvent],
    extra: i64,
) -> SessionMeta {
    let total = usage_total(usage).unwrap_or(0) + extra;
    SessionMeta {
        agent,
        created_at: created,
        updated_at: created + 60_000,
        tokens_used: (total > 0).then_some(total),
        ..meta(key, key)
    }
}

fn write(store: &Store, meta: &SessionMeta, units: &[IndexUnit], usage: &[UsageEvent]) {
    assert!(store
        .write_session_guarded(meta, meta.updated_at, units, &[], usage, &|_| 0, None, None)
        .unwrap());
}

fn total(rows: &[UsageRow]) -> i64 {
    rows.iter().map(|(_, tokens)| tokens.total()).sum()
}

fn tokens_of(store: &Store, key: &str) -> Option<i64> {
    store.get_session(key).unwrap().and_then(|s| s.tokens_used)
}

// ---------------------------------------------------------------- 类别怎么拆

#[test]
fn token_kinds_never_change_the_total() {
    // input 里含着缓存读写的来源:缓存从 input 里减出来,合计不变
    let inclusive = TokenKinds::input_inclusive(1000, 50, 200, 700);
    assert_eq!(
        (inclusive.input, inclusive.cache_write, inclusive.cache_read),
        (100, 200, 700)
    );
    assert_eq!(inclusive.total(), 1050);
    assert_eq!(inclusive.prompt(), 1000);
    // 缓存比 input 还多(来源自相矛盾):整笔当作分不开的,合计仍是输入加输出
    assert_eq!(
        TokenKinds::input_inclusive(100, 5, 80, 80),
        TokenKinds::unsplit(105)
    );
    // 来源另报的合计多了补进 unsplit,少了从 input 里减
    assert_eq!(TokenKinds::exclusive(10, 5, 0, 0).fit(40).unsplit, 25);
    assert_eq!(TokenKinds::exclusive(100, 5, 0, 80).fit(105).input, 20);
    assert_eq!(
        TokenKinds::exclusive(10, 5, 0, 80).fit(20),
        TokenKinds::unsplit(20)
    );
    // 负数与 0 不产生用量
    assert_eq!(TokenKinds::exclusive(-5, -1, 0, 0).total(), 0);
    assert_eq!(usage_total(&[]), None);
}

#[test]
fn slots_and_prompt_tiers() {
    assert_eq!(usage_slot(0), 0);
    assert_eq!(usage_slot(-5), 0);
    assert_eq!(usage_slot(USAGE_SLOT_MS * 7 + 123), USAGE_SLOT_MS * 7);
    assert_eq!(
        [1, 100_000, 100_001, 200_000, 200_001, 272_000, 272_001].map(prompt_tier),
        [0, 0, 1, 1, 2, 2, 3]
    );
    // 一次调用的档位看送进模型的长度(输入 + 缓存读写),输出不算
    let long = UsageEvent::new(
        Some(1),
        None,
        TokenKinds::exclusive(10, 500_000, 20_000, 190_000),
    );
    assert_eq!(long.tier, 2);
    // 会话级的合计不是一次调用,不分档;没有时间、没有模型
    let whole = UsageEvent::session_total(TokenKinds::exclusive(900_000, 1, 0, 0));
    assert_eq!((whole.tier, whole.timestamp, whole.model), (0, None, None));
    // 0 或负数的时间就是没有时间,空的模型名就是没有模型
    let bare = UsageEvent::new(Some(0), Some("  "), TokenKinds::unsplit(1));
    assert_eq!((bare.timestamp, bare.model), (None, None));
}

// ---------------------------------------------------------------- 写入

/// 各行之和恒等于会话的合计;明细按 (格, 模型, 快速模式, 提示长度档) 相加
#[test]
fn usage_rows_add_up_to_the_session_total() {
    let (_dir, store) = temp_store();
    let created = at(3, 1, 9, 0);
    let mut fast = call(at(3, 1, 9, 20), "opus", 7, 3);
    fast.fast = true;
    let long = UsageEvent::new(
        Some(at(3, 1, 9, 21)),
        Some("opus"),
        TokenKinds {
            input: 1,
            output: 2,
            cache_write_5m: 30,
            cache_write_1h: 40,
            cache_write: 5,
            cache_read: 150_000,
            unsplit: 0,
        },
    );
    let usage = [
        // 同一格、同一个模型的两次调用并成一行
        call(at(3, 1, 9, 16), "opus", 100, 10),
        call(at(3, 1, 9, 29), "opus", 200, 20),
        // 快速模式、更长的提示各自成行
        fast,
        long.clone(),
        // 换了模型、过了午夜
        call(at(3, 2, 0, 5), "haiku", 1000, 1),
        // 来源不记时间与模型的:会话开始那一格、会话的模型
        UsageEvent::new(None, None, TokenKinds::unsplit(9)),
    ];
    let mut m = session("claude-code:a", AgentId::ClaudeCode, created, &usage, 0);
    m.model = Some("sonnet".into());
    write(&store, &m, &[], &usage);

    let rows = store.usage_rows(&m.key).unwrap();
    let slot = |ts: i64| usage_slot(ts);
    assert_eq!(
        rows.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(),
        vec![
            (slot(created), "sonnet".to_string(), false, 0),
            (slot(at(3, 1, 9, 16)), "opus".to_string(), false, 0),
            (slot(at(3, 1, 9, 16)), "opus".to_string(), false, 1),
            (slot(at(3, 1, 9, 16)), "opus".to_string(), true, 0),
            (slot(at(3, 2, 0, 5)), "haiku".to_string(), false, 0),
        ]
    );
    assert_eq!(rows[0].1, TokenKinds::unsplit(9));
    assert_eq!(rows[1].1, TokenKinds::exclusive(300, 30, 0, 0));
    assert_eq!(rows[2].1, long.tokens, "各类 token 原样分开存");
    assert_eq!(total(&rows), m.tokens_used.unwrap());
    assert_eq!(tokens_of(&store, &m.key), m.tokens_used);

    // 来源另报的合计比明细大:差的那部分补成一行分不出类别的,落在会话开始那一格
    let mut more = m.clone();
    more.tokens_used = Some(m.tokens_used.unwrap() + 1000);
    write(&store, &more, &[], &usage);
    let rows = store.usage_rows(&m.key).unwrap();
    assert_eq!(rows[0].1, TokenKinds::unsplit(1009));
    assert_eq!(total(&rows), more.tokens_used.unwrap());

    // 重写整组替换:少了的调用不留
    let fewer = [call(at(3, 1, 9, 16), "opus", 5, 5)];
    let m = session("claude-code:a", AgentId::ClaudeCode, created, &fewer, 0);
    write(&store, &m, &[], &fewer);
    let rows = store.usage_rows(&m.key).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(total(&rows), 10);
    assert_eq!(tokens_of(&store, &m.key), Some(10));

    // 一个 token 都没有:一行也不留
    let none = session("claude-code:a", AgentId::ClaudeCode, created, &[], 0);
    write(&store, &none, &[], &[]);
    assert!(store.usage_rows(&m.key).unwrap().is_empty());
    assert_eq!(tokens_of(&store, &m.key), None);
}

/// 只记得出合计的会话:一行,落在开会话那一格、记在会话的模型上。quick 阶段只写会话行的那条
/// 路上各行之和也等于合计
#[test]
fn a_bare_total_is_one_row_at_the_start_of_the_session() {
    let (_dir, store) = temp_store();
    let created = at(5, 5, 23, 50);
    let mut m = session("hermes:1", AgentId::Hermes, created, &[], 700);
    m.model = Some("glm".into());
    store.write_session(&m, m.updated_at, &[]).unwrap();
    assert_eq!(
        store.usage_rows(&m.key).unwrap(),
        vec![(
            (usage_slot(created), "glm".to_string(), false, 0),
            TokenKinds::unsplit(700)
        )]
    );

    // 来源自己分得出类别的会话级合计:类别留着,时间与模型跟会话走
    let kinds = TokenKinds::exclusive(500, 100, 60, 40);
    write(&store, &m, &[], &[UsageEvent::session_total(kinds)]);
    assert_eq!(
        store.usage_rows(&m.key).unwrap(),
        vec![((usage_slot(created), "glm".to_string(), false, 0), kinds)]
    );

    // quick 路径:合计涨了,多出来的先补在会话开始那一格(随后的全量解析换成明细)
    let mut grown = m.clone();
    grown.tokens_used = Some(1000);
    store.write_meta_only(&[(grown.clone(), 0)]).unwrap();
    let rows = store.usage_rows(&m.key).unwrap();
    assert_eq!(total(&rows), 1000);
    assert_eq!(rows[0].1.unsplit, 300);
    // 合计变小了:整组换成一行
    let mut shrunk = m.clone();
    shrunk.tokens_used = Some(120);
    store.write_meta_only(&[(shrunk, 0)]).unwrap();
    assert_eq!(
        store.usage_rows(&m.key).unwrap(),
        vec![(
            (usage_slot(created), "glm".to_string(), false, 0),
            TokenKinds::unsplit(120)
        )]
    );
    // 没变就不动;新会话的 quick 行也自带一行
    let fresh = session("hermes:2", AgentId::Hermes, created, &[], 44);
    store.write_meta_only(&[(fresh.clone(), 0)]).unwrap();
    store.write_meta_only(&[(fresh.clone(), 0)]).unwrap();
    assert_eq!(total(&store.usage_rows(&fresh.key).unwrap()), 44);
}

/// 没有创建时间的会话:用量进合计,不进任何一天
#[test]
fn usage_without_any_time_only_counts_toward_the_total() {
    let (_dir, store) = temp_store();
    let mut m = session("codex:undated", AgentId::Codex, 0, &[], 50);
    m.updated_at = 0;
    store.write_session(&m, 1, &[]).unwrap();
    assert_eq!(store.usage_rows(&m.key).unwrap()[0].0 .0, 0);
    let d = store.insights(day(3, 10)).unwrap();
    assert_eq!(d.tokens, 50);
    assert!(d.daily_tokens.is_empty());
}

// ---------------------------------------------------------------- 时段

/// 这 7 天的 token 是这 7 天里花掉的:七天前开、这周还在跑的会话这周花的照算,之前花的不算;
/// 模型榜单里每个模型只算花在它自己身上的
#[test]
fn insights_count_tokens_when_and_where_they_were_spent() {
    let (_dir, store) = temp_store();
    let today = day(3, 20);
    // 3/1 开的长会话:上上周、上周、这周各有调用,中途换过模型
    let long_usage = [
        call(at(3, 1, 10, 0), "opus", 1000, 0),
        call(at(3, 9, 10, 0), "opus", 200, 0),
        call(at(3, 13, 23, 59), "opus", 30, 0),
        call(at(3, 14, 0, 0), "haiku", 4, 0),
        call(at(3, 20, 8, 0), "sonnet", 5000, 0),
    ];
    let mut long = session(
        "claude-code:long",
        AgentId::ClaudeCode,
        at(3, 1, 10, 0),
        &long_usage,
        0,
    );
    long.model = Some("sonnet".into());
    write(
        &store,
        &long,
        &[prompt(0, at(3, 1, 10, 0)), prompt(1, at(3, 20, 8, 0))],
        &long_usage,
    );
    // 这周新开的、只有合计的会话:合计算在开会话那天、它的模型上
    let mut bare = session("hermes:new", AgentId::Hermes, at(3, 18, 12, 0), &[], 70_000);
    bare.model = Some("glm".into());
    bare.project_path = "/tmp/other".into();
    bare.project_name = "other".into();
    write(&store, &bare, &[prompt(0, at(3, 18, 12, 0))], &[]);
    // 子代理:token 照算,会话数不算
    let sub_usage = [call(at(3, 19, 9, 0), "haiku", 600, 0)];
    let mut sub = session(
        "claude-code:sub",
        AgentId::ClaudeCode,
        at(3, 19, 9, 0),
        &sub_usage,
        0,
    );
    sub.spawned = true;
    sub.model = Some("haiku".into());
    write(&store, &sub, &[prompt(0, at(3, 19, 9, 0))], &sub_usage);
    // 明天的调用(时钟漂移的脏数据):进合计,不进任何一天。来源也没记模型、会话也没有模型:
    // 不上模型榜单
    let future_usage = [UsageEvent::new(
        Some(at(3, 21, 9, 0)),
        None,
        TokenKinds::unsplit(1),
    )];
    let future = session(
        "claude-code:future",
        AgentId::ClaudeCode,
        at(3, 20, 9, 0),
        &future_usage,
        0,
    );
    write(&store, &future, &[], &future_usage);

    let d = store.insights(today).unwrap();
    assert_eq!(d.tokens, 1234 + 5000 + 70_000 + 600 + 1);
    assert_eq!(
        d.daily_tokens,
        vec![
            (day(3, 1), 1000),
            (day(3, 9), 200),
            (day(3, 13), 30),
            (day(3, 14), 4),
            (day(3, 18), 70_000),
            (day(3, 19), 600),
            (day(3, 20), 5000),
        ]
    );
    // Last 7 days = 3/14–3/20,前 7 天 = 3/7–3/13
    let (cur, prev) = d.last_week_pair();
    assert_eq!(cur.tokens, 4 + 70_000 + 600 + 5000);
    assert_eq!(prev.tokens, 230);
    assert_eq!(cur.sessions, 2, "这周开的两个;3/1 开的长会话不算新开");

    let by = |rows: &[UsageTally], name: &str| {
        rows.iter()
            .find(|row| row.name == name)
            .map(|row| (row.sessions, row.prompts, row.tokens))
    };
    // token 按每次调用的模型;会话数与提问数仍按会话最后用的模型
    assert_eq!(
        by(&d.models, "opus"),
        Some((0, 0, 1230)),
        "用过、却不是哪个会话最后用的"
    );
    assert_eq!(by(&d.models, "haiku"), Some((0, 0, 604)), "子代理不算会话");
    assert_eq!(by(&d.models, "sonnet"), Some((1, 2, 5000)));
    assert_eq!(by(&d.models, "glm"), Some((1, 1, 70_000)));
    assert_eq!(
        d.models.iter().map(|row| row.tokens).sum::<i64>(),
        d.tokens - 1,
        "只差那条没有模型的"
    );
    assert_eq!(
        by(&d.agents, "claude-code"),
        Some((2, 2, 1234 + 5000 + 600 + 1))
    );
    assert_eq!(by(&d.agents, "hermes"), Some((1, 1, 70_000)));
    assert_eq!(by(&d.projects, "proj"), Some((2, 2, 1234 + 5000 + 600 + 1)));
    assert_eq!(by(&d.projects, "other"), Some((1, 1, 70_000)));
}

/// 年度总结:token 按花掉的时间归年、按每次调用的模型归模型;跨年的会话各算各年的
#[test]
fn the_year_counts_what_was_spent_in_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    let store = Store::open(&path).expect("open store");
    let last_year = chrono::Local
        .with_ymd_and_hms(2025, 12, 31, 23, 50, 0)
        .single()
        .unwrap()
        .timestamp_millis();
    let usage = [
        call(last_year, "opus", 900, 0),
        call(at(1, 1, 0, 5), "opus", 50, 0),
        call(at(6, 1, 12, 0), "sonnet", 7, 0),
    ];
    let m = session(
        "claude-code:cross",
        AgentId::ClaudeCode,
        last_year,
        &usage,
        0,
    );
    write(
        &store,
        &m,
        &[prompt(0, last_year), prompt(1, at(1, 1, 0, 5))],
        &usage,
    );
    let (from, to) = (at(1, 1, 0, 0), at(12, 31, 0, 0));
    let spent = |store: &Store| {
        let mut tokens: Vec<(String, String, i64)> = store
            .year_activity(from, to)
            .unwrap()
            .tokens
            .into_iter()
            .map(|t| (t.agent, t.model, t.tokens))
            .collect();
        tokens.sort();
        tokens
    };
    let expected = vec![
        ("claude-code".to_string(), "opus".to_string(), 50),
        ("claude-code".to_string(), "sonnet".to_string(), 7),
    ];
    assert_eq!(spent(&store), expected);
    let y = store.year_activity(from, to).unwrap();
    assert_eq!(y.prompts.len(), 1, "去年那句不算");
    assert!(y.sessions.is_empty(), "会话是去年开的");

    // 还没被新版迁移过的老库(没有用量明细的表):只读打开照样出数,退回原先的算法——会话合计
    // 算在开会话的那一年
    drop(store);
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch(
        "DROP TABLE usage; DROP TABLE gone_sessions; DROP TABLE gone_prompts; DROP TABLE usage_floors;",
    )
    .unwrap();
    drop(raw);
    let old = Store::open_read_only(&path).unwrap();
    assert!(spent(&old).is_empty(), "去年开的会话,合计不算今年");
    let all = old.year_activity(last_year - 1000, to).unwrap();
    assert_eq!(all.tokens.iter().map(|t| t.tokens).sum::<i64>(), 957);
    assert_eq!(all.prompts.len(), 2);
}

// ---------------------------------------------------------------- 保留

/// 一条有提问、有用量的 Claude Code 会话
fn worked(store: &Store, key: &str, created: i64) -> SessionMeta {
    let usage = [
        call(created, "opus", 100, 0),
        call(created + 86_400_000, "opus", 20, 0),
    ];
    let mut m = session(key, AgentId::ClaudeCode, created, &usage, 0);
    m.model = Some("opus".into());
    write(
        store,
        &m,
        &[
            prompt(0, created),
            IndexUnit {
                role: Role::Assistant,
                text: "secret reply".into(),
                ..prompt(1, created + 1000)
            },
            prompt(2, created + 86_400_000),
            // 子代理道上的话不算提问
            IndexUnit {
                sidechain_id: Some("side".into()),
                ..prompt(3, created + 2000)
            },
        ],
        &usage,
    );
    m
}

/// Insights 里随会话出入的那几个数
fn numbers(store: &Store) -> (i64, i64, i64, i64) {
    let d = store.insights(day(12, 1)).unwrap();
    (d.sessions, d.prompts, d.tokens, d.active_days())
}

/// 转录没了(Claude Code 清掉了 30 天没动的):会话从列表与搜索里消失,数字一个不少;
/// 同一个会话再回来,换成新的那份,不算两遍
#[test]
fn numbers_outlive_the_transcript() {
    let (_dir, store) = temp_store();
    let m = worked(&store, "claude-code:kept", at(3, 1, 9, 0));
    let before = store.insights(day(12, 1)).unwrap();
    assert_eq!(numbers(&store), (1, 2, 120, 2));

    store.remove_session(&m.key).unwrap();
    assert_eq!(tokens_of(&store, &m.key), None, "不在列表里了");
    assert!(store.search("secret", &[], None, 10).unwrap().0.is_empty());
    assert!(store.search("prompt", &[], None, 10).unwrap().0.is_empty());
    assert_eq!(store.gone_sessions().unwrap(), vec![(m.key.clone(), true)]);
    let after = store.insights(day(12, 1)).unwrap();
    assert_eq!(numbers(&store), (1, 2, 120, 2));
    assert_eq!(after.daily, before.daily);
    assert_eq!(after.daily_tokens, before.daily_tokens);
    assert_eq!(after.daily_sessions, before.daily_sessions);
    assert_eq!(after.hourly, before.hourly);
    assert_eq!(after.agents, before.agents);
    assert_eq!(after.projects, before.projects);
    assert_eq!(after.models, before.models);
    assert_eq!(after.trend_agents, before.trend_agents);
    assert!(
        after.projects_recent.is_empty(),
        "按项目的那张表点进去是会话列表,只列还在的"
    );
    // 年度总结同样照算;它的提问已经数过,输入历史不用再补
    let y = store
        .year_activity(at(1, 1, 0, 0), at(12, 31, 0, 0))
        .unwrap();
    assert_eq!(y.prompts.len(), 2);
    assert_eq!(y.sessions.len(), 1);
    assert_eq!(y.tokens.iter().map(|t| t.tokens).sum::<i64>(), 120);
    assert!(y.claude_ids.contains("kept"));

    // 放回原处:同一个 key 再入库,留着的那份作废
    let usage = [call(at(3, 1, 9, 0), "opus", 100, 5)];
    let back = SessionMeta {
        tokens_used: Some(105),
        ..m.clone()
    };
    write(&store, &back, &[prompt(0, at(3, 1, 9, 0))], &usage);
    assert!(store.gone_sessions().unwrap().is_empty());
    assert_eq!(numbers(&store), (1, 1, 105, 1));
    // quick 阶段先回来的也一样(全量解析之前各行之和已经等于合计)
    store.remove_session(&m.key).unwrap();
    store.write_meta_only(&[(back.clone(), 0)]).unwrap();
    assert!(store.gone_sessions().unwrap().is_empty());
    assert_eq!(numbers(&store).2, 105);
}

/// 在 Wake 里删除 / 隐藏的会话也照算(token 是花掉了的);取消隐藏后回来的那份替换它
#[test]
fn deleting_in_wake_keeps_the_numbers_too() {
    let (_dir, store) = temp_store();
    let m = worked(&store, "claude-code:trashed", at(3, 1, 9, 0));
    store
        .remove_trashed_sessions(std::slice::from_ref(&m.key), &HashMap::new())
        .unwrap();
    assert!(store.is_key_tombstoned(&m.key));
    assert_eq!(numbers(&store), (1, 2, 120, 2));
    // 批量清理走另一条路,同样留着
    let other = worked(&store, "claude-code:cleaned", at(4, 1, 9, 0));
    let (listed, _) = store.list_sessions(&SessionFilter::default()).unwrap();
    store.complete_cleanup(&listed, 42).unwrap();
    assert_eq!(numbers(&store), (2, 4, 240, 4));

    store
        .release_tombstones(&[m.key.clone(), other.key.clone()], &[])
        .unwrap();
    worked(&store, "claude-code:trashed", at(3, 1, 9, 0));
    assert_eq!(numbers(&store), (2, 4, 240, 4));
    assert_eq!(
        store.gone_sessions().unwrap(),
        vec![(other.key.clone(), true)]
    );
}

/// 同一份文件换了归属、要以新的 key 入库:旧 key 的数字不留
#[test]
fn a_forgotten_session_leaves_nothing() {
    let (_dir, store) = temp_store();
    let m = worked(&store, "claude-code:moved", at(3, 1, 9, 0));
    store.forget_session(&m.key).unwrap();
    assert!(store.gone_sessions().unwrap().is_empty());
    assert!(store.usage_rows(&m.key).unwrap().is_empty());
    assert_eq!(numbers(&store), (0, 0, 0, 0));
    // 留过数字、后来又被忘掉的也清干净
    let m = worked(&store, "claude-code:moved", at(3, 1, 9, 0));
    store.remove_session(&m.key).unwrap();
    store.forget_session(&m.key).unwrap();
    assert_eq!(numbers(&store), (0, 0, 0, 0));
}

/// 位置被移除或停用:它底下留着的数字不再计入,加回来就恢复
#[test]
fn a_removed_location_stops_counting_until_it_is_back() {
    let (_dir, store) = temp_store();
    let here = worked(&store, "claude-code:here", at(3, 1, 9, 0));
    let mut away = worked(&store, "claude-code:away", at(4, 1, 9, 0));
    away.file_path = "/mnt/backup/away.jsonl".into();
    store.forget_session(&away.key).unwrap();
    let away = {
        let usage = [call(at(4, 1, 9, 0), "opus", 7, 0)];
        let m = SessionMeta {
            tokens_used: Some(7),
            ..away
        };
        write(&store, &m, &[prompt(0, at(4, 1, 9, 0))], &usage);
        m
    };
    store.remove_session(&here.key).unwrap();
    store.remove_session(&away.key).unwrap();
    assert_eq!(numbers(&store), (2, 3, 127, 3));

    let under_tmp = |_: &str, _: &str, path: &str| path.starts_with("/tmp/");
    assert!(store.recount_gone(&under_tmp).unwrap());
    assert!(!store.recount_gone(&under_tmp).unwrap(), "没变就不写");
    assert_eq!(
        store.gone_sessions().unwrap(),
        vec![(away.key.clone(), false), (here.key.clone(), true)]
    );
    assert_eq!(numbers(&store), (1, 2, 120, 2));
    let y = store
        .year_activity(at(1, 1, 0, 0), at(12, 31, 0, 0))
        .unwrap();
    assert_eq!(y.tokens.iter().map(|t| t.tokens).sum::<i64>(), 120);
    assert!(!y.claude_ids.contains("away"), "不计入的,输入历史可以补");

    assert!(store.recount_gone(&|_, _, _| true).unwrap());
    assert_eq!(numbers(&store), (2, 3, 127, 3));

    // 同一个目录改挂到别家名下(Pi 的位置移除后当 Oh My Pi 加回来):路径有主,但不是这一家——
    // 不算回来,那些文件会以新的身份另行入库
    assert!(store
        .recount_gone(&|agent, host, _| agent == "omp" && host.is_empty())
        .unwrap());
    assert_eq!(numbers(&store), (0, 0, 0, 0));
    assert!(store
        .recount_gone(&|agent, host, _| agent == "claude-code" && host.is_empty())
        .unwrap());
    assert_eq!(numbers(&store), (2, 3, 127, 3));
}

/// 重建索引不动留着的数字,还在的会话的行清掉等重扫
#[test]
fn a_rebuild_keeps_what_cannot_be_scanned_again() {
    let (_dir, store) = temp_store();
    let gone = worked(&store, "claude-code:gone", at(3, 1, 9, 0));
    let live = worked(&store, "claude-code:live", at(4, 1, 9, 0));
    store.remove_session(&gone.key).unwrap();
    store.rebuild_all().unwrap();
    assert_eq!(total(&store.usage_rows(&gone.key).unwrap()), 120);
    assert!(store.usage_rows(&live.key).unwrap().is_empty());
    assert_eq!(numbers(&store), (1, 2, 120, 2));
}

/// 同一会话在两台机器上各有一份镜像:一份没了、一份还在,只算还在的那份
#[test]
fn a_kept_mirror_does_not_count_beside_the_live_one() {
    let (_dir, store) = temp_store();
    let local = worked(&store, "claude-code:m1", at(3, 1, 9, 0));
    let mut remote = worked(&store, "claude-code:hosta:m1", at(3, 1, 9, 0));
    remote.id = "m1".into();
    remote.host = "hosta".into();
    store.forget_session(&remote.key).unwrap();
    let usage = [call(at(3, 1, 9, 0), "opus", 120, 0)];
    write(&store, &remote, &[prompt(0, at(3, 1, 9, 0))], &usage);
    assert_eq!(numbers(&store).0, 1);
    store.remove_session(&local.key).unwrap();
    assert_eq!(numbers(&store), (1, 1, 120, 1), "还在的那份说了算");
    store.remove_session(&remote.key).unwrap();
    assert_eq!(numbers(&store).0, 1, "两份都没了也只算一个会话");
}

/// 别家目录里那份引擎转录会顶上来的会话,出库时不留数字——回来的那份自己带着数
#[test]
fn sessions_whose_engine_copy_returns_are_not_kept() {
    let (_dir, store) = temp_store();
    // 外壳产品的会话(Craft):整家不留
    let mut craft = worked(&store, "craft-agents:c1", at(3, 1, 9, 0));
    craft.agent = AgentId::CraftAgents;
    store.forget_session(&craft.key).unwrap();
    write(&store, &craft, &[], &[]);
    store.remove_session(&craft.key).unwrap();
    assert!(store.gone_sessions().unwrap().is_empty());
    assert!(store.usage_rows(&craft.key).unwrap().is_empty());

    // 有副本记在名下的原件(Alma 的线程,副本是 Codex 那份 rollout)
    let alma = |store: &Store| {
        let mut m = worked(store, "alma:t1", at(3, 2, 9, 0));
        m.agent = AgentId::Alma;
        store.forget_session(&m.key).unwrap();
        let usage = [call(at(3, 2, 9, 0), "gpt", 300, 0)];
        let m = SessionMeta {
            tokens_used: Some(300),
            ..m
        };
        write(store, &m, &[prompt(0, at(3, 2, 9, 0))], &usage);
        m
    };
    let copy_usage = [call(at(3, 2, 9, 0), "gpt", 310, 0)];
    let copy = session("codex:r1", AgentId::Codex, at(3, 2, 9, 0), &copy_usage, 0);
    let write_copy = |store: &Store| {
        store
            .write_session_guarded(
                &copy,
                copy.updated_at,
                &[prompt(0, at(3, 2, 9, 0))],
                &[],
                &copy_usage,
                &|_| 0,
                None,
                Some("alma:t1"),
            )
            .unwrap()
    };
    let original = alma(&store);
    // 原件在:副本收成认领、不入库,也不留数字
    assert!(!write_copy(&store));
    assert!(store.is_key_claimed(&copy.key));
    assert_eq!(numbers(&store), (1, 1, 300, 1));
    // 原件没了(在 Alma 里删了):认领会放开、副本会回来,原件的数字不留
    store.remove_session(&original.key).unwrap();
    assert!(store.gone_sessions().unwrap().is_empty());
    assert!(store.sync_linked_claims().unwrap());
    assert!(write_copy(&store));
    assert_eq!(numbers(&store), (1, 1, 310, 1));

    // 用户在 Wake 里隐藏原件:它一直压着副本,数字留着
    let original = alma(&store);
    assert!(store.sync_linked_claims().unwrap(), "副本又被原件认领");
    assert_eq!(numbers(&store), (1, 1, 300, 1));
    store
        .remove_trashed_sessions(std::slice::from_ref(&original.key), &HashMap::new())
        .unwrap();
    assert_eq!(store.gone_sessions().unwrap(), vec![(original.key, true)]);
    assert!(!write_copy(&store), "隐藏的原件还压着副本");
    assert_eq!(numbers(&store), (1, 1, 300, 1));
}

/// 原件早先留下了数字、副本后来才出现(原件所在的位置先被扫到并清掉):副本入库时原件的数字作废
#[test]
fn a_late_copy_replaces_the_kept_original() {
    let (_dir, store) = temp_store();
    let mut original = worked(&store, "alma:t9", at(3, 2, 9, 0));
    original.agent = AgentId::Alma;
    store.forget_session(&original.key).unwrap();
    write(
        &store,
        &SessionMeta {
            tokens_used: Some(300),
            ..original.clone()
        },
        &[prompt(0, at(3, 2, 9, 0))],
        &[call(at(3, 2, 9, 0), "gpt", 300, 0)],
    );
    store.remove_session(&original.key).unwrap();
    assert_eq!(numbers(&store), (1, 1, 300, 1));

    let usage = [call(at(3, 2, 9, 0), "gpt", 310, 0)];
    let copy = session("codex:r9", AgentId::Codex, at(3, 2, 9, 0), &usage, 0);
    assert!(store
        .write_session_guarded(
            &copy,
            copy.updated_at,
            &[prompt(0, at(3, 2, 9, 0))],
            &[],
            &usage,
            &|_| 0,
            None,
            Some("alma:t9"),
        )
        .unwrap());
    assert!(store.gone_sessions().unwrap().is_empty());
    assert_eq!(numbers(&store), (1, 1, 310, 1));
}

/// 外壳认领一个早先留下数字的 key:那段对话由认领它的会话数着,留下的作废
#[test]
fn claiming_a_key_drops_what_it_left_behind() {
    let (_dir, store) = temp_store();
    let live = worked(&store, "claude-code:live", at(3, 1, 9, 0));
    let gone = worked(&store, "claude-code:gone", at(3, 2, 9, 0));
    store.remove_session(&gone.key).unwrap();
    assert_eq!(numbers(&store).2, 240);
    assert!(store
        .replace_claims(AgentId::CraftAgents, &[live.key.clone(), gone.key.clone()])
        .unwrap());
    assert!(store.gone_sessions().unwrap().is_empty());
    assert_eq!(numbers(&store), (0, 0, 0, 0));
    assert!(store.usage_rows(&live.key).unwrap().is_empty());
    assert!(store.usage_rows(&gone.key).unwrap().is_empty());
}

/// 只有会话级合计的分叉(Droid):原会话没了以后它展开,创建时间退回到复制来的那段开头——合计
/// 仍然落在它自己开始的那一天,不跟着挪到原会话开始的那天(2026-12-25 Codex review)
#[test]
fn a_fork_with_only_a_total_keeps_its_own_day() {
    let (_dir, store) = temp_store();
    let started = at(3, 1, 9, 0);
    let forked = at(3, 5, 9, 0);
    let total = |tokens: i64| {
        [UsageEvent::session_total(TokenKinds::exclusive(
            tokens, 0, 0, 0,
        ))]
    };
    let source = session("droid:source", AgentId::Droid, started, &total(120), 0);
    write(&store, &source, &[prompt(0, started)], &total(120));
    let fork = session("droid:fork", AgentId::Droid, forked, &total(7), 0);
    write(&store, &fork, &[prompt(0, forked)], &total(7));
    assert!(store
        .replace_parent_links(AgentId::Droid, &[(fork.key.clone(), source.key.clone())])
        .unwrap());
    store.remove_session(&source.key).unwrap();

    // 分叉重新解析、展开了:创建时间成了复制来的第一条的
    let unfolded = SessionMeta {
        created_at: started,
        ..fork.clone()
    };
    write(
        &store,
        &unfolded,
        &[prompt(0, started), prompt(1, forked)],
        &total(7),
    );
    let rows = store.usage_rows(&fork.key).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0 .0, usage_slot(forked), "落在它自己开始的那一格");
    assert_eq!(
        store.insights(day(12, 1)).unwrap().daily_tokens,
        vec![(day(3, 1), 120), (day(3, 5), 7)]
    );
}

/// 原会话的转录没了、数字留着,它的分支把开头复制来的那段展开:那段的调用与提问不能再算一遍。
/// 出库时给还在的分支记下"从哪一刻起才是自己的",此后写入与统计都不算那之前的
#[test]
fn an_unfolded_branch_does_not_recount_its_source() {
    let (_dir, store) = temp_store();
    let started = at(3, 1, 9, 0);
    let branched = at(3, 5, 9, 0);
    // 原会话:两次调用、两句提问
    let source_usage = [
        call(started, "opus", 100, 0),
        call(started + 60_000, "opus", 20, 0),
    ];
    let source = session(
        "claude-code:source",
        AgentId::ClaudeCode,
        started,
        &source_usage,
        0,
    );
    write(
        &store,
        &source,
        &[prompt(0, started), prompt(2, started + 60_000)],
        &source_usage,
    );
    // 分支(折着):创建时间是它自己说的第一句话;只有自己的一次调用、一句提问
    let own = [call(branched, "opus", 7, 0)];
    let branch = session("claude-code:branch", AgentId::ClaudeCode, branched, &own, 0);
    write(&store, &branch, &[prompt(1, branched)], &own);
    // 分出来还没说话的分支:整份都是复制来的,创建时间还是原会话的
    let silent = session("claude-code:silent", AgentId::ClaudeCode, started, &[], 0);
    write(&store, &silent, &[], &[]);
    // 子代理不是分支
    let mut sub = session("claude-code:sub", AgentId::ClaudeCode, started + 5, &[], 0);
    sub.spawned = true;
    write(&store, &sub, &[], &[]);
    let links: Vec<(String, String)> = [&branch, &silent, &sub]
        .map(|child| (child.key.clone(), source.key.clone()))
        .into();
    assert!(store
        .replace_parent_links(AgentId::ClaudeCode, &links)
        .unwrap());
    assert_eq!(numbers(&store), (3, 3, 127, 2));

    // 原会话的转录被清掉
    store.remove_session(&source.key).unwrap();
    assert_eq!(numbers(&store), (3, 3, 127, 2));

    // 分支重新解析、展开了:复制来的两次调用、两句提问带着原来的时间出现在它里面
    let mut unfolded_usage = source_usage.to_vec();
    unfolded_usage.extend(own.clone());
    let mut unfolded = session(
        "claude-code:branch",
        AgentId::ClaudeCode,
        started,
        &unfolded_usage,
        0,
    );
    unfolded.file_path = branch.file_path.clone();
    let all_prompts = [
        prompt(0, started),
        prompt(1, started + 60_000),
        prompt(2, branched),
    ];
    write(&store, &unfolded, &all_prompts, &unfolded_usage);
    assert_eq!(
        total(&store.usage_rows(&branch.key).unwrap()),
        7,
        "只留它自己的那次调用"
    );
    assert_eq!(tokens_of(&store, &branch.key), Some(7), "合计跟着明细");
    // 没说过话的分支展开后整份都是复制来的
    let mut silent_unfolded = session(
        "claude-code:silent",
        AgentId::ClaudeCode,
        started,
        &source_usage,
        0,
    );
    silent_unfolded.file_path = silent.file_path.clone();
    write(
        &store,
        &silent_unfolded,
        &[prompt(0, started), prompt(1, started + 60_000)],
        &source_usage,
    );
    assert!(store.usage_rows(&silent.key).unwrap().is_empty());
    assert_eq!(tokens_of(&store, &silent.key), None);
    assert_eq!(
        numbers(&store),
        (3, 3, 127, 2),
        "一次调用、一句提问都没多算"
    );
    let y = store
        .year_activity(at(1, 1, 0, 0), at(12, 31, 0, 0))
        .unwrap();
    assert_eq!(y.prompts.len(), 3);
    assert_eq!(y.tokens.iter().map(|t| t.tokens).sum::<i64>(), 127);

    // 分支后来也没了:留下的是它自己的那部分
    store.remove_session(&branch.key).unwrap();
    assert_eq!(numbers(&store), (3, 3, 127, 2));
    // 原会话从废纸篓放回来、分支重新折上:各归各的
    write(
        &store,
        &source,
        &[prompt(0, started), prompt(2, started + 60_000)],
        &source_usage,
    );
    write(&store, &branch, &[prompt(1, branched)], &own);
    assert_eq!(numbers(&store), (3, 3, 127, 2));
    assert!(store.gone_sessions().unwrap().is_empty());
}

/// 别家的分叉不随原会话在不在而展开,不画线:原会话没了,分叉的数照旧
#[test]
fn forks_that_stay_folded_get_no_floor() {
    let (_dir, store) = temp_store();
    let started = at(3, 1, 9, 0);
    let source = session("codex:source", AgentId::Codex, started, &[], 10);
    write(&store, &source, &[prompt(0, started)], &[]);
    // 这家的分叉创建时间与原会话一样(复制来的头),有自己的调用
    let own = [call(started + 1000, "gpt", 5, 0)];
    let fork = session("codex:fork", AgentId::Codex, started, &own, 0);
    write(&store, &fork, &[prompt(0, started + 1000)], &own);
    store
        .replace_parent_links(AgentId::Codex, &[(fork.key.clone(), source.key.clone())])
        .unwrap();
    store.remove_session(&source.key).unwrap();
    write(&store, &fork, &[prompt(0, started + 1000)], &own);
    assert_eq!(total(&store.usage_rows(&fork.key).unwrap()), 5);
    assert_eq!(numbers(&store), (2, 2, 15, 1));
}

// ---------------------------------------------------------------- 迁移

/// 老库首开:已有的会话按合计各补一行(就是原先的算法),并挂上全量重解析的旗子
#[test]
fn an_older_index_starts_from_the_session_totals() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    {
        let store = Store::open(&path).unwrap();
        let mut with = session("codex:with", AgentId::Codex, at(3, 1, 9, 0), &[], 500);
        with.model = Some("gpt".into());
        store.write_session(&with, with.updated_at, &[]).unwrap();
        let without = session("gemini:none", AgentId::Gemini, at(3, 2, 9, 0), &[], 0);
        store
            .write_session(&without, without.updated_at, &[])
            .unwrap();
    }
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch(
        "DROP TABLE usage; DROP TABLE gone_sessions; DROP TABLE gone_prompts; DROP TABLE usage_floors;
         UPDATE schema_meta SET value = '29' WHERE key = 'fts_format';",
    )
    .unwrap();
    drop(raw);

    let store = Store::open(&path).unwrap();
    assert!(store.needs_fts_reindex());
    assert_eq!(
        store.usage_rows("codex:with").unwrap(),
        vec![(
            (usage_slot(at(3, 1, 9, 0)), "gpt".to_string(), false, 0),
            TokenKinds::unsplit(500)
        )]
    );
    assert!(store.usage_rows("gemini:none").unwrap().is_empty());
    let d = store.insights(day(3, 10)).unwrap();
    assert_eq!(d.tokens, 500);
    assert_eq!(d.daily_tokens, vec![(day(3, 1), 500)]);
    // 再开一次不重复补
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(total(&store.usage_rows("codex:with").unwrap()), 500);
}

// ---------------------------------------------------------------- 真实数据冒烟

/// 人眼核对用:打印一份索引的用量数字,与从原始转录独立算出来的对照。只读打开
/// `WAKE_USAGE_DB` 指的库(用 `wake-cli --db <临时路径> index` 现建一份,别指正在用的那份),
/// 默认不跑:
/// `WAKE_USAGE_DB=/path/to/trial.db cargo test -p wake-core --test usage -- --ignored --nocapture`
#[test]
#[ignore = "reads the index named by WAKE_USAGE_DB"]
fn print_the_usage_figures_of_an_index() {
    let Some(path) = std::env::var_os("WAKE_USAGE_DB") else {
        return;
    };
    let store = Store::open_read_only(std::path::Path::new(&path)).unwrap();
    let today = chrono::Local::now().date_naive();
    let d = store.insights(today).unwrap();
    let (cur, prev) = d.last_week_pair();
    println!(
        "sessions {} prompts {} tokens {} active days {}",
        d.sessions,
        d.prompts,
        d.tokens,
        d.active_days()
    );
    println!(
        "last 7 days: tokens {} (before {}), sessions {}, prompts {}",
        cur.tokens, prev.tokens, cur.sessions, cur.prompts
    );
    for (name, rows) in [("agents", &d.agents), ("models", &d.models)] {
        let mut rows: Vec<&UsageTally> = rows.iter().filter(|row| row.tokens > 0).collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.tokens));
        println!("{name}:");
        for row in rows.iter().take(12) {
            println!(
                "  {:<28} {:>15} tokens {:>5} sessions",
                row.name, row.tokens, row.sessions
            );
        }
    }
    for (day, tokens) in d.daily_tokens.iter().rev().take(8) {
        println!("  {day} {tokens}");
    }
}
