//! Contract cases for authentication, the catalogue and the account routes.

use super::http::Ctx;
use super::{CaseResult, pass};
use crate::account::{Balance, Limits, NoticeList, UsageGroupBy, UsageReport};
use crate::catalogue::ModelList;
use crate::currency::has_bare_dollar;
use crate::error::ErrorCode;
use crate::routes;

fn no_bare_dollar(what: &str, body: &str) -> Result<(), String> {
    ensure!(
        !has_bare_dollar(body),
        "{what} renders a bare `$` (every amount must carry A$ or US$): {}",
        body.chars().take(300).collect::<String>()
    );
    Ok(())
}

pub(super) async fn missing_key(ctx: &Ctx) -> CaseResult {
    let reply = ctx.send(ctx.get_anonymous(routes::MODELS)).await?;
    reply.expect_error(401, &[ErrorCode::InvalidApiKey])?;
    pass()
}

pub(super) async fn corrupt_key(ctx: &Ctx) -> CaseResult {
    // Same prefix and body, last character changed: the checksum no longer matches.
    let secret = ctx.key.expose_secret();
    let (head, last) = secret.split_at(secret.len() - 1);
    let flipped = format!("{head}{}", if last == "a" { "b" } else { "a" });
    let reply = ctx
        .send(ctx.http.get(ctx.url(routes::BALANCE)).bearer_auth(&flipped))
        .await?;
    reply.expect_error(401, &[ErrorCode::InvalidApiKey])?;
    let reply = ctx
        .send(
            ctx.http
                .get(ctx.url(routes::BALANCE))
                .bearer_auth("sk-not-an-imperium-key"),
        )
        .await?;
    reply.expect_error(401, &[ErrorCode::InvalidApiKey])?;
    pass()
}

pub(super) async fn every_route_needs_a_key(ctx: &Ctx) -> CaseResult {
    for path in [
        routes::MODELS,
        routes::BALANCE,
        routes::USAGE,
        routes::LIMITS,
        routes::NOTICES,
    ] {
        let reply = ctx.send(ctx.get_anonymous(path)).await?;
        ensure!(
            reply.status == 401,
            "GET {path} without a key answered {}",
            reply.status
        );
    }
    for path in [routes::CHAT_COMPLETIONS, routes::REVOKE_SELF] {
        let reply = ctx.send(ctx.http.post(ctx.url(path)).body("{}")).await?;
        ensure!(
            reply.status == 401,
            "POST {path} without a key answered {}",
            reply.status
        );
    }
    pass()
}

pub(super) async fn models(ctx: &Ctx) -> CaseResult {
    let reply = ctx.fetch(routes::MODELS).await?;
    reply.expect(200)?;
    let list: ModelList = reply.json()?;
    ensure!(
        list.object == "list",
        "object is `{}`, not `list`",
        list.object
    );
    ensure!(!list.data.is_empty(), "the catalogue is empty");
    for entry in &list.data {
        ensure!(
            entry.object == "model",
            "{}: object is `{}`",
            entry.id,
            entry.object
        );
        ensure!(
            entry
                .id
                .split_once('/')
                .is_some_and(|(p, m)| !p.is_empty() && !m.is_empty()),
            "catalogue id `{}` is not `<provider>/<model>`",
            entry.id
        );
        ensure!(
            entry.pricing.currency == ctx.currency,
            "{}: priced in {}, but the account bills in {}",
            entry.id,
            entry.pricing.currency,
            ctx.currency
        );
        ensure!(
            !entry.pricing.price_version.is_empty(),
            "{}: no price_version",
            entry.id
        );
        ensure!(
            entry.context_window > 0 && entry.max_output > 0,
            "{}: no limits",
            entry.id
        );
        ensure!(
            !entry.data_policy.is_empty(),
            "{}: no route data policy",
            entry.id
        );
    }
    no_bare_dollar("the catalogue", &reply.body)?;
    pass()
}

pub(super) async fn balance(ctx: &Ctx) -> CaseResult {
    let reply = ctx.fetch(routes::BALANCE).await?;
    reply.expect(200)?;
    let balance: Balance = reply.json()?;
    ensure!(balance.balance_micro >= 0, "the balance is negative");
    ensure!(balance.reserved_micro >= 0, "reserved is negative");
    ensure!(
        balance.balance_display == balance.currency.format_micro(balance.balance_micro),
        "balance_display `{}` is not `{}`",
        balance.balance_display,
        balance.currency.format_micro(balance.balance_micro)
    );
    no_bare_dollar("the balance", &reply.body)?;
    pass()
}

pub(super) async fn usage(ctx: &Ctx) -> CaseResult {
    for group_by in [
        None,
        Some(UsageGroupBy::Model),
        Some(UsageGroupBy::Day),
        Some(UsageGroupBy::Key),
    ] {
        let mut request = ctx
            .get(routes::USAGE)
            .query(&[("from", "2026-01-01"), ("to", "2026-01-30")]);
        if let Some(group_by) = group_by {
            let name = serde_json::to_value(group_by).map_err(|e| e.to_string())?;
            request = request.query(&[("group_by", name.as_str().unwrap_or("model"))]);
        }
        let reply = ctx.send(request).await?;
        reply.expect(200)?;
        let report: UsageReport = reply.json()?;
        ensure!(
            report.currency == ctx.currency,
            "usage is in {}",
            report.currency
        );
        if let Some(group_by) = group_by {
            ensure!(
                report.group_by == group_by,
                "group_by echoed as {:?}",
                report.group_by
            );
        }
        let sum: i64 = report.rows.iter().map(|row| row.charged_micro).sum();
        ensure!(
            sum == report.total_charged_micro,
            "rows sum to {sum}, total says {}",
            report.total_charged_micro
        );
        ensure!(
            report.total_charged_display
                == report.currency.format_micro(report.total_charged_micro),
            "total_charged_display `{}` is wrong",
            report.total_charged_display
        );
        no_bare_dollar("usage", &reply.body)?;
    }
    pass()
}

pub(super) async fn usage_bad_query(ctx: &Ctx) -> CaseResult {
    for query in [
        [("group_by", "bogus")],
        [("from", "yesterday")],
        [("to", "2026-13-45")],
        [("to", "2026-02-30")],
    ] {
        let reply = ctx.send(ctx.get(routes::USAGE).query(&query)).await?;
        reply.expect_error(400, &[ErrorCode::InvalidRequest])?;
    }
    pass()
}

pub(super) async fn usage_window_cap(ctx: &Ctx) -> CaseResult {
    // The gateway answers at most 366 days; a longer window would be a full-history ledger scan.
    let reply = ctx
        .send(
            ctx.get(routes::USAGE)
                .query(&[("from", "2025-01-01"), ("to", "2026-12-31")]),
        )
        .await?;
    reply.expect_error(400, &[ErrorCode::InvalidRequest])?;
    pass()
}

pub(super) async fn usage_inverted_range(ctx: &Ctx) -> CaseResult {
    let reply = ctx
        .send(
            ctx.get(routes::USAGE)
                .query(&[("from", "2026-02-10"), ("to", "2026-02-01")]),
        )
        .await?;
    reply.expect_error(400, &[ErrorCode::InvalidRequest])?;
    pass()
}

pub(super) async fn limits(ctx: &Ctx) -> CaseResult {
    let reply = ctx.fetch(routes::LIMITS).await?;
    reply.expect(200)?;
    let limits: Limits = reply.json()?;
    ensure!(
        limits.currency == ctx.currency,
        "limits are in {}",
        limits.currency
    );
    for (name, value) in [
        ("per_request_micro", limits.per_request_micro),
        ("daily_micro", limits.daily_micro),
        ("monthly_micro", limits.monthly_micro),
    ] {
        ensure!(value.is_none_or(|v| v >= 0), "{name} is negative");
    }
    // There is no write route for a key.
    let reply = ctx.send(ctx.post(routes::LIMITS).body("{}")).await?;
    ensure!(
        matches!(reply.status, 404 | 405),
        "POST {} answered {}: a key must not be able to change limits",
        routes::LIMITS,
        reply.status
    );
    pass()
}

pub(super) async fn notices(ctx: &Ctx) -> CaseResult {
    let reply = ctx.fetch(routes::NOTICES).await?;
    reply.expect(200)?;
    let list: NoticeList = reply.json()?;
    for notice in &list.notices {
        ensure!(!notice.id.is_empty(), "a notice has no id");
        ensure!(
            !notice.message.is_empty(),
            "notice {} has no message",
            notice.id
        );
        ensure!(
            notice.created_at.contains('T'),
            "notice {}: created_at is not RFC 3339",
            notice.id
        );
    }
    no_bare_dollar("the notices", &reply.body)?;
    pass()
}
