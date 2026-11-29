//! Contract cases for `/v1/chat/completions`: both modes, tool calls, the failures, and the
//! idempotency semantics of `Imperium-Request-Id`.

use std::time::Duration;

use super::http::{ChatCall, Ctx, Reply, fresh_request_id};
use super::{CaseResult, Verdict, pass};
use crate::account::Balance;
use crate::chat::{
    ChatResponse, FinishReason, FunctionDef, Tool, ToolChoice, ToolChoiceMode, ToolType,
};
use crate::error::{Charge, ErrorCode, RETRY_AFTER_HEADER};
use crate::policy::DataPolicy;
use crate::routes;
use crate::scenario::Scenario;
use crate::sse::{StreamEvent, parse_stream};

fn with_tool(mut request: crate::chat::ChatRequest) -> crate::chat::ChatRequest {
    request.tools = Some(vec![Tool {
        kind: ToolType::Function,
        function: FunctionDef {
            name: "lookup_weather".to_string(),
            description: Some("Looks up the weather for a city.".to_string()),
            parameters: Some(serde_json::json!({
                "type": "object",
                "properties": {"input": {"type": "string"}},
                "required": ["input"]
            })),
        },
    }]);
    request.tool_choice = Some(ToolChoice::Mode(ToolChoiceMode::Required));
    request
}

async fn balance_micro(ctx: &Ctx) -> Result<i64, String> {
    let reply = ctx.fetch(routes::BALANCE).await?;
    reply.expect(200)?;
    Ok(reply.json::<Balance>()?.balance_micro)
}

/// Decodes a stream that may have been cut short: events up to the last complete one.
fn events_so_far(reply: &Reply) -> Result<Vec<StreamEvent>, String> {
    let complete = match reply.body.rfind("\n\n") {
        Some(end) => &reply.body[..end + 2],
        None => "",
    };
    parse_stream(complete).map_err(|error| format!("{error}: {}", reply.excerpt()))
}

pub(super) async fn non_streaming(ctx: &Ctx) -> CaseResult {
    let reply = ctx
        .chat(&ctx.request("Say hello."), ChatCall::default())
        .await?;
    reply.expect(200)?;
    ensure!(
        reply
            .header("content-type")
            .is_some_and(|t| t.starts_with("application/json")),
        "content-type is {:?}",
        reply.header("content-type")
    );
    let response: ChatResponse = reply.json()?;
    ensure!(
        response.object == "chat.completion",
        "object is `{}`",
        response.object
    );
    ensure!(!response.choices.is_empty(), "no choices");
    let message = &response.choices[0].message;
    ensure!(
        message.content.is_some() || message.tool_calls.is_some(),
        "the answer has neither content nor tool calls"
    );
    let usage = &response.usage;
    ensure!(
        usage.total_tokens == usage.prompt_tokens + usage.completion_tokens,
        "total_tokens is not the sum"
    );
    ensure!(usage.cost_micro >= 0, "negative cost_micro");
    ensure!(
        usage.currency == ctx.currency,
        "usage.currency is {}, the account bills in {}",
        usage.currency,
        ctx.currency
    );
    pass()
}

pub(super) async fn charge_is_booked(ctx: &Ctx) -> CaseResult {
    let before = balance_micro(ctx).await?;
    let reply = ctx
        .chat(&ctx.request("Count to three."), ChatCall::default())
        .await?;
    reply.expect(200)?;
    let cost = reply.json::<ChatResponse>()?.usage.cost_micro;
    let after = balance_micro(ctx).await?;
    ensure!(
        before - after == cost,
        "balance fell by {} but usage.cost_micro says {cost}",
        before - after
    );
    pass()
}

pub(super) async fn streaming_usage(ctx: &Ctx) -> CaseResult {
    let request = ctx.request("Stream a greeting.").streaming();
    let reply = ctx.chat(&request, ChatCall::default()).await?;
    reply.expect(200)?;
    ensure!(
        reply.body_error.is_none(),
        "the stream broke: {:?}",
        reply.body_error
    );
    ensure!(
        reply
            .header("content-type")
            .is_some_and(|t| t.starts_with("text/event-stream")),
        "content-type is {:?}",
        reply.header("content-type")
    );
    let events =
        parse_stream(&reply.body).map_err(|error| format!("{error}: {}", reply.excerpt()))?;
    ensure!(
        events.last() == Some(&StreamEvent::Done),
        "the stream does not end with [DONE]"
    );
    let mut assembler = crate::chat::StreamAssembler::new();
    let mut ids = std::collections::HashSet::new();
    let mut chunks = Vec::new();
    for event in &events {
        match event {
            StreamEvent::Chunk(chunk) => {
                ids.insert(chunk.id.clone());
                assembler.push(chunk);
                chunks.push(chunk);
            }
            StreamEvent::Error(body) => {
                return Err(format!("error event in a good stream: {body:?}"));
            }
            StreamEvent::Done => {}
        }
    }
    ensure!(ids.len() == 1, "chunks carry {} different ids", ids.len());
    let last = chunks.last().ok_or("no chunks")?;
    ensure!(last.choices.is_empty(), "the last chunk still has choices");
    let usage = last.usage.as_ref().ok_or("the last chunk has no usage")?;
    ensure!(usage.cost_micro >= 0, "negative cost_micro");
    ensure!(
        usage.currency == ctx.currency,
        "usage.currency is {}",
        usage.currency
    );
    ensure!(
        chunks[..chunks.len() - 1]
            .iter()
            .all(|chunk| chunk.usage.is_none()),
        "usage appears before the last chunk"
    );
    let assembled = assembler.finish();
    ensure!(!assembled.content.is_empty(), "the stream produced no text");
    ensure!(assembled.finish_reason.is_some(), "no choice finished");
    pass()
}

pub(super) async fn streaming_tool_call(ctx: &Ctx) -> CaseResult {
    let request = with_tool(ctx.request("What is the weather in Paris?").streaming());
    let call = ChatCall {
        scenario: Some(Scenario::ToolCall),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&request, call).await?;
    reply.expect(200)?;
    ensure!(
        reply.body_error.is_none(),
        "the stream broke: {:?}",
        reply.body_error
    );
    let events =
        parse_stream(&reply.body).map_err(|error| format!("{error}: {}", reply.excerpt()))?;
    let mut assembler = crate::chat::StreamAssembler::new();
    for event in &events {
        if let StreamEvent::Chunk(chunk) = event {
            assembler.push(chunk);
        }
    }
    let assembled = assembler.finish();
    ensure!(
        !assembled.tool_calls.is_empty(),
        "no tool call in the stream"
    );
    let call = &assembled.tool_calls[0];
    ensure!(!call.id.is_empty(), "the tool call has no id");
    ensure!(
        call.function.name == "lookup_weather",
        "called `{}`",
        call.function.name
    );
    serde_json::from_str::<serde_json::Value>(&call.function.arguments).map_err(|error| {
        format!(
            "tool arguments are not JSON ({error}): {}",
            call.function.arguments
        )
    })?;
    ensure!(
        assembled.finish_reason == Some(FinishReason::ToolCalls),
        "finish_reason is {:?}",
        assembled.finish_reason
    );
    ensure!(
        assembled.usage.is_some(),
        "no final usage chunk after the tool call"
    );
    ensure!(
        events.last() == Some(&StreamEvent::Done),
        "the stream does not end with [DONE]"
    );
    pass()
}

pub(super) async fn non_streaming_tool_call(ctx: &Ctx) -> CaseResult {
    let request = with_tool(ctx.request("What is the weather in Paris?"));
    let call = ChatCall {
        scenario: Some(Scenario::ToolCall),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&request, call).await?;
    reply.expect(200)?;
    let response: ChatResponse = reply.json()?;
    let choice = response.choices.first().ok_or("no choices")?;
    let calls = choice
        .message
        .tool_calls
        .as_ref()
        .ok_or("no tool_calls in the message")?;
    ensure!(!calls.is_empty(), "tool_calls is empty");
    ensure!(
        calls[0].function.name == "lookup_weather",
        "called `{}`",
        calls[0].function.name
    );
    ensure!(
        choice.finish_reason == Some(FinishReason::ToolCalls),
        "finish_reason is {:?}",
        choice.finish_reason
    );
    pass()
}

/// A failure after the stream began is charged (settled on the provider's usage, or on the full
/// hold, flagged `estimated`): the id becomes `request_charged` and the balance falls by exactly
/// the reported charge.
pub(super) async fn mid_stream_failure(ctx: &Ctx) -> CaseResult {
    let id = fresh_request_id();
    let request = ctx.request("Stream, then fail.").streaming();
    let call = ChatCall {
        request_id: Some(&id),
        scenario: Some(Scenario::MidStreamFailure),
        ..ChatCall::default()
    };
    let before = balance_micro(ctx).await?;
    let reply = ctx.chat(&request, call).await?;
    // The status was already sent when the failure came.
    reply.expect(200)?;
    let events = events_so_far(&reply)?;
    ensure!(
        !events.contains(&StreamEvent::Done),
        "a failed stream still ends with [DONE]"
    );
    let reported = events.iter().find_map(|event| match event {
        StreamEvent::Error(body) => Some(body.error.clone()),
        _ => None,
    });
    // A live connection must carry the error event; a dropped one is only a transport failure.
    ensure!(
        reported.is_some() || reply.body_error.is_some(),
        "the stream neither carried an error event nor broke off: {}",
        reply.excerpt()
    );
    // The id is spent: reusing it meets the charge.
    let again = ChatCall {
        request_id: Some(&id),
        ..ChatCall::default()
    };
    let conflict = ctx.chat(&ctx.request("again"), again).await?;
    let body = conflict.expect_error(409, &[ErrorCode::RequestCharged])?;
    let charge = body
        .error
        .charge
        .ok_or("the 409 after a failed stream carries no charge")?;
    if let Some(detail) = &reported {
        ensure!(
            detail.charge == Some(charge),
            "the error event reports {:?}, the 409 says {charge:?}",
            detail.charge
        );
    }
    let after = balance_micro(ctx).await?;
    ensure!(
        before - after == charge.cost_micro,
        "balance fell by {} but the reported charge is {}",
        before - after,
        charge.cost_micro
    );
    pass()
}

pub(super) async fn bad_request(ctx: &Ctx) -> CaseResult {
    let reply = ctx
        .chat(
            &ctx.request(""),
            ChatCall {
                raw_body: Some("{not json"),
                ..ChatCall::default()
            },
        )
        .await?;
    reply.expect_error(400, &[ErrorCode::InvalidRequest])?;
    pass()
}

pub(super) async fn unknown_model(ctx: &Ctx) -> CaseResult {
    let request = crate::chat::ChatRequest::user("nobody/no-such-model", "hi");
    let reply = ctx.chat(&request, ChatCall::default()).await?;
    reply.expect_error(404, &[ErrorCode::ModelNotFound])?;
    pass()
}

pub(super) async fn payment_required(ctx: &Ctx) -> CaseResult {
    let call = ChatCall {
        scenario: Some(Scenario::InsufficientBalance),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    let body = reply.expect_error(
        402,
        &[ErrorCode::InsufficientBalance, ErrorCode::CapExceeded],
    )?;
    ensure!(body.error.cap.is_some(), "a 402 must name the cap it hit");
    pass()
}

pub(super) async fn data_policy_widening(ctx: &Ctx) -> CaseResult {
    if ctx.default_policy == DataPolicy::Standard {
        return Ok(Verdict::Skip(
            "the account default is `standard`, so no policy is weaker".to_string(),
        ));
    }
    let weaker = ["standard", "no_training"]
        .into_iter()
        .filter(|name| {
            name.parse::<DataPolicy>()
                .is_ok_and(|policy| policy < ctx.default_policy)
        })
        .collect::<Vec<_>>();
    for policy in weaker {
        let call = ChatCall {
            policy: Some(policy),
            ..ChatCall::default()
        };
        let reply = ctx.chat(&ctx.request("hi"), call).await?;
        reply.expect_error(403, &[ErrorCode::DataPolicyWidening])?;
    }
    // The account's own policy is never a widening.
    let call = ChatCall {
        policy: Some(ctx.default_policy.as_str()),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    reply.expect(200)?;
    // A stricter policy narrows: it runs, or no route meets it (451), but is never a 403.
    let call = ChatCall {
        policy: Some("zdr"),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    ensure!(
        matches!(reply.status, 200 | 451),
        "a stricter policy answered {}: {}",
        reply.status,
        reply.excerpt()
    );
    // A policy that does not exist is a bad request.
    let call = ChatCall {
        policy: Some("whatever"),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    reply.expect_error(400, &[ErrorCode::InvalidRequest])?;
    pass()
}

pub(super) async fn rate_limited(ctx: &Ctx) -> CaseResult {
    let call = ChatCall {
        scenario: Some(Scenario::RateLimited),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    reply.expect_error(429, &[ErrorCode::RateLimited])?;
    let wait = reply
        .header(RETRY_AFTER_HEADER)
        .ok_or("a 429 must carry Retry-After")?;
    wait.trim()
        .parse::<u64>()
        .map_err(|_| format!("Retry-After `{wait}` is not whole seconds"))?;
    pass()
}

pub(super) async fn no_route(ctx: &Ctx) -> CaseResult {
    let call = ChatCall {
        scenario: Some(Scenario::NoRoute),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    reply.expect_error(451, &[ErrorCode::NoRouteForPolicy])?;
    pass()
}

pub(super) async fn provider_error(ctx: &Ctx) -> CaseResult {
    let call = ChatCall {
        scenario: Some(Scenario::ProviderError),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    ensure!(
        (500..600).contains(&reply.status),
        "expected a 5xx, got {}: {}",
        reply.status,
        reply.excerpt()
    );
    let body = reply.error_body()?;
    ensure!(
        matches!(
            body.error.code,
            ErrorCode::ProviderError | ErrorCode::ServiceUnavailable | ErrorCode::InternalError
        ),
        "5xx carries code {:?}",
        body.error.code
    );
    pass()
}

pub(super) async fn malformed_request_id(ctx: &Ctx) -> CaseResult {
    let call = ChatCall {
        request_id: Some("not-a-ulid"),
        ..ChatCall::default()
    };
    let reply = ctx.chat(&ctx.request("hi"), call).await?;
    reply.expect_error(400, &[ErrorCode::InvalidRequest])?;
    pass()
}

pub(super) async fn charged_conflict(ctx: &Ctx) -> CaseResult {
    let id = fresh_request_id();
    let call = || ChatCall {
        request_id: Some(&id),
        ..ChatCall::default()
    };
    let first = ctx.chat(&ctx.request("charge me once"), call()).await?;
    first.expect(200)?;
    let charged: Charge = first.json::<ChatResponse>()?.usage.charge();
    let before = balance_micro(ctx).await?;
    let second = ctx.chat(&ctx.request("charge me once"), call()).await?;
    let body = second.expect_error(409, &[ErrorCode::RequestCharged])?;
    ensure!(
        body.error.charge == Some(charged),
        "the 409 carries {:?}, the first answer charged {charged:?}",
        body.error.charge
    );
    ensure!(
        balance_micro(ctx).await? == before,
        "the reused id was charged again"
    );
    pass()
}

pub(super) async fn in_flight_conflict(ctx: &Ctx) -> CaseResult {
    let id = fresh_request_id();
    let slow = async {
        let call = ChatCall {
            request_id: Some(&id),
            scenario: Some(Scenario::Slow),
            ..ChatCall::default()
        };
        ctx.chat(&ctx.request("take your time"), call).await
    };
    let reuse = async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let call = ChatCall {
            request_id: Some(&id),
            ..ChatCall::default()
        };
        ctx.chat(&ctx.request("take your time"), call).await
    };
    let (first, second) = tokio::join!(slow, reuse);
    let second = second?;
    let body = second.expect_error(409, &[ErrorCode::RequestInFlight])?;
    ensure!(
        body.error.charge.is_none(),
        "an in-flight 409 must not carry a charge"
    );
    ensure!(
        second.header(RETRY_AFTER_HEADER).is_some(),
        "an in-flight 409 should carry Retry-After"
    );
    let first = first?;
    first.expect(200)?;
    // Now the id is charged.
    let third = ctx
        .chat(
            &ctx.request("take your time"),
            ChatCall {
                request_id: Some(&id),
                ..ChatCall::default()
            },
        )
        .await?;
    third.expect_error(409, &[ErrorCode::RequestCharged])?;
    pass()
}

pub(super) async fn released_runs_again(ctx: &Ctx) -> CaseResult {
    let id = fresh_request_id();
    let failing = ChatCall {
        request_id: Some(&id),
        scenario: Some(Scenario::InsufficientBalance),
        ..ChatCall::default()
    };
    ctx.chat(&ctx.request("retry me"), failing)
        .await?
        .expect(402)?;
    // A failure with zero charge releases the id: it may run again.
    let again = ChatCall {
        request_id: Some(&id),
        ..ChatCall::default()
    };
    ctx.chat(&ctx.request("retry me"), again)
        .await?
        .expect(200)?;
    pass()
}
