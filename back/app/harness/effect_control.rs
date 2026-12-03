//! Decide what a native loop may do with an enrolled operation. I/O adapters never
//! interpret a missing acknowledgement as permission to repeat a mutation.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::replay::uuid;

#[derive(Deserialize)]
struct Open {
    operation_id: String,
    settled: bool,
    authorized: bool,
    waiting: bool,
    authorization_id: Option<String>,
    wait_for_children: bool,
    permit: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boundary {
    Task { external: bool },
    Conversation { skill: bool, permit: Option<bool> },
}

impl Boundary {
    pub(crate) fn kind(self, frame: &str) -> String {
        let scope = match self {
            Self::Task { .. } => "task",
            Self::Conversation { .. } => "conversation",
        };
        format!("{scope}-tool-{frame}")
    }

    fn is_task(self) -> bool {
        matches!(self, Self::Task { .. })
    }

    fn cannot_wait_for_children(self) -> bool {
        !matches!(self, Self::Task { external: false })
    }
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Dispatch {
    Unclaimed,
    Claimed,
    Acknowledged,
    Conflicting,
}

#[derive(Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Approval {
    Pending,
    Approved,
    Denied,
    Expired,
    Invalidated,
    Executing,
    Completed,
    Failed,
    OutcomeUnknown,
}

#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
enum Invocation {
    Ready {
        success: bool,
        rejected: bool,
        wait_for_children: bool,
    },
    ApprovalRequired,
    ApprovalClosed {
        status: Approval,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Completion {
    Receipt,
    Authorization,
    Children,
}

impl Completion {
    fn kind(self) -> &'static str {
        match self {
            Self::Receipt => "receipt",
            Self::Authorization => "authorization",
            Self::Children => "children",
        }
    }

    pub(crate) fn allows(self, response: &Value) -> bool {
        match self {
            Self::Receipt => response["kind"] == "receipt",
            _ => response["kind"] == "suspend" && response["reason"] == self.kind(),
        }
    }
}

struct Operation<'a> {
    call_id: &'a str,
    operation_id: &'a str,
    boundary: Boundary,
}

impl Operation<'_> {
    fn frame(&self, kind: &str) -> Value {
        json!({"kind":self.boundary.kind(kind),"call_id":self.call_id,"operation_id":self.operation_id})
    }

    fn response(&self, input: &mut impl BufRead, kind: &str) -> Result<Value, &'static str> {
        let frame = receive(input)?;
        if frame["kind"] != self.boundary.kind(kind)
            || frame["call_id"] != self.call_id
            || frame["operation_id"] != self.operation_id
        {
            return Err("Tool evidence does not belong to the outstanding operation");
        }
        Ok(frame)
    }

    fn observe(
        &self,
        input: &mut impl BufRead,
        output: &mut impl Write,
        fact: &str,
    ) -> Result<Value, &'static str> {
        let mut frame = self.frame("observe");
        frame["fact"] = json!(fact);
        send(output, frame)?;
        self.response(input, "fact")
    }

    fn plan(
        &self,
        output: &mut impl Write,
        action: &str,
        completion: Option<Completion>,
        status: Option<&str>,
    ) -> Result<(), &'static str> {
        let mut frame = self.frame("plan");
        frame["action"] = json!(action);
        if let Some(completion) = completion {
            frame["completion"] = json!(completion.kind());
        }
        if let Some(status) = status {
            frame["status"] = json!(status);
        }
        send(output, frame)
    }
}

/// Approval status after claim is never a grant to invoke again.
fn rejected_approval(status: Approval) -> Result<&'static str, &'static str> {
    match status {
        Approval::Denied => Ok("denied"),
        Approval::Expired => Ok("expired"),
        Approval::Invalidated => Ok("invalidated"),
        _ => Err("The authorized tool's earlier outcome is unknown."),
    }
}

fn completion(children: bool, restricted: bool) -> Result<Completion, &'static str> {
    if children {
        if restricted {
            return Err("This tool cannot suspend for Task children.");
        }
        Ok(Completion::Children)
    } else {
        Ok(Completion::Receipt)
    }
}

fn invocation_result(
    result: Invocation,
    read_only: bool,
    restricted_children: bool,
) -> Result<(&'static str, Completion, Option<&'static str>), &'static str> {
    match result {
        Invocation::Ready {
            success,
            rejected,
            wait_for_children,
        } => {
            if !read_only && !success && !rejected {
                return Err("The tool's effect needs reconciliation.");
            }
            Ok((
                "settle",
                completion(wait_for_children, restricted_children)?,
                None,
            ))
        }
        Invocation::ApprovalRequired => Ok(("wait", Completion::Authorization, None)),
        Invocation::ApprovalClosed { status } => Ok((
            "reject",
            Completion::Receipt,
            Some(rejected_approval(status)?),
        )),
    }
}

pub(crate) fn negotiate(
    input: &mut impl BufRead,
    output: &mut impl Write,
    call_id: &str,
    saved: Option<&str>,
    read_only: bool,
    boundary: Boundary,
) -> Result<Completion, &'static str> {
    let frame = receive(input)?;
    if frame["kind"] != boundary.kind("open") || frame["call_id"] != call_id {
        return Err("missing tool enrolment");
    }
    let opened: Open = serde_json::from_value(frame).map_err(|_| "invalid tool enrolment")?;
    if !uuid(&opened.operation_id)
        || saved.is_some_and(|id| id != opened.operation_id)
        || (saved.is_none()
            && (opened.settled || opened.waiting || opened.authorization_id.is_some()))
        || (opened.waiting && (opened.settled || opened.authorization_id.is_none()))
        || (!opened.settled && (opened.authorized || opened.wait_for_children))
        || (boundary.is_task() && opened.permit.is_some())
        || (opened.wait_for_children && boundary.cannot_wait_for_children())
        || opened
            .authorization_id
            .as_deref()
            .is_some_and(|id| !uuid(id))
    {
        return Err("invalid tool operation or saved receipt");
    }
    let operation = Operation {
        call_id,
        operation_id: &opened.operation_id,
        boundary,
    };
    if let Boundary::Conversation { skill, permit } = boundary {
        if permit.is_some() && opened.permit.is_some() {
            return Err("The conversation tool adapter cannot replace the native reply verdict.");
        }
        let permit = permit
            .or(opened.permit)
            .ok_or("Missing conversation reply verdict.")?;
        // A started conversational mutation has no Task-style dispatch
        // evidence. A lost receipt cannot open a new invocation.
        if saved.is_some() && !opened.settled && !opened.waiting && !read_only {
            return Err("The original conversation tool outcome is unknown.");
        }
        if skill && (opened.settled || permit) {
            operation.plan(output, "skill", Some(Completion::Receipt), None)?;
            return Ok(Completion::Receipt);
        }
        if !opened.settled && !permit {
            operation.plan(output, "invented_turn", Some(Completion::Receipt), None)?;
            return Ok(Completion::Receipt);
        }
    }
    if opened.settled {
        let result = completion(
            opened.wait_for_children,
            boundary.cannot_wait_for_children(),
        )?;
        let action = match (opened.authorized, read_only) {
            (false, _) => "reuse",
            (true, true) => "verify_read",
            (true, false) if boundary.is_task() => "verify_effect",
            (true, false) => "reuse",
        };
        operation.plan(output, action, Some(result), None)?;
        return Ok(result);
    }
    if boundary.is_task() && saved.is_some() {
        let observed = operation.observe(input, output, "dispatch")?;
        let status: Dispatch = Dispatch::deserialize(&observed["state"])
            .map_err(|_| "invalid Task dispatch evidence")?;
        match status {
            Dispatch::Conflicting => {
                return Err("The original Task tool dispatch belongs to another operation.");
            }
            Dispatch::Unclaimed => {}
            Dispatch::Claimed | Dispatch::Acknowledged => {
                let action = if read_only {
                    "recover_read"
                } else {
                    "recover_effect"
                };
                operation.plan(output, action, Some(Completion::Receipt), None)?;
                return Ok(Completion::Receipt);
            }
        }
    }
    if opened.waiting {
        let observed = operation.observe(input, output, "authorization")?;
        let status = Approval::deserialize(&observed["state"])
            .map_err(|_| "invalid Task approval evidence")?;
        match status {
            Approval::Pending => {
                operation.plan(output, "wait", Some(Completion::Authorization), None)?;
                return Ok(Completion::Authorization);
            }
            Approval::Approved => {}
            closed => {
                operation.plan(
                    output,
                    "reject",
                    Some(Completion::Receipt),
                    Some(rejected_approval(closed)?),
                )?;
                return Ok(Completion::Receipt);
            }
        }
    }
    operation.plan(output, "invoke", None, None)?;
    let observed = operation.response(input, "outcome")?;
    let result = serde_json::from_value(observed).map_err(|_| "invalid Task invocation outcome")?;
    let (action, result, status) =
        invocation_result(result, read_only, boundary.cannot_wait_for_children())?;
    operation.plan(output, action, Some(result), status)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0766ecde-f271-450e-ba5b-43c123e77b88";
    const OTHER: &str = "488e79ff-096a-47ef-aa63-d354b8de1aeb";

    fn restored(waiting: bool, frames: &[Value]) -> (Result<Completion, &'static str>, Vec<Value>) {
        let mut input = Vec::new();
        let opening = json!({
            "kind":"task-tool-open","call_id":"saved-call","operation_id":ID,
            "settled":false,"authorized":false,"waiting":waiting,
            "authorization_id":waiting.then_some(OTHER),"wait_for_children":false,
        });
        for frame in std::iter::once(&opening).chain(frames) {
            send(&mut input, frame.clone()).unwrap();
        }
        let mut output = Vec::new();
        let result = negotiate(
            &mut input.as_slice(),
            &mut output,
            "saved-call",
            Some(ID),
            false,
            Boundary::Task { external: false },
        );
        let frames = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        (result, frames)
    }

    fn fact(operation: &str, state: &str) -> Value {
        json!({"kind":"task-tool-fact","call_id":"saved-call","operation_id":operation,"state":state})
    }

    #[test]
    fn a_conversation_never_reopens_a_lost_write_or_dispatches_an_invented_turn() {
        for (saved, permit, expected) in
            [(Some(ID), true, None), (None, false, Some("invented_turn"))]
        {
            let mut input = Vec::new();
            send(
                &mut input,
                json!({
                    "kind":"conversation-tool-open","call_id":"saved-call","operation_id":ID,
                    "settled":false,"authorized":false,"waiting":false,"wait_for_children":false,
                    "permit":permit,
                }),
            )
            .unwrap();
            let mut output = Vec::new();
            let result = negotiate(
                &mut input.as_slice(),
                &mut output,
                "saved-call",
                saved,
                false,
                Boundary::Conversation {
                    skill: false,
                    permit: None,
                },
            );
            if let Some(action) = expected {
                assert_eq!(result, Ok(Completion::Receipt));
                let plan: Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(plan["action"], action);
            } else {
                assert!(result.is_err());
                assert!(output.is_empty());
            }
        }
    }

    #[test]
    fn dispatch_evidence_takes_precedence_over_an_old_approval() {
        for state in ["claimed", "acknowledged"] {
            let (result, sent) = restored(true, &[fact(ID, state)]);
            assert_eq!(result, Ok(Completion::Receipt));
            assert_eq!(sent.len(), 2);
            assert_eq!(sent[0]["fact"], "dispatch");
            assert_eq!(sent[1]["action"], "recover_effect");
        }
        for evidence in [fact(ID, "conflicting"), fact(OTHER, "unclaimed")] {
            let (result, sent) = restored(true, &[evidence]);
            assert!(result.is_err());
            assert_eq!(sent.len(), 1);
        }
    }

    #[test]
    fn only_a_separate_live_approval_can_reopen_an_unclaimed_operation() {
        let unclaimed = fact(ID, "unclaimed");
        let (result, sent) = restored(true, &[unclaimed.clone(), fact(ID, "pending")]);
        assert_eq!(result, Ok(Completion::Authorization));
        assert_eq!(sent[2]["action"], "wait");
        let (result, sent) = restored(true, &[unclaimed.clone(), fact(ID, "expired")]);
        assert_eq!(result, Ok(Completion::Receipt));
        assert_eq!(sent[2]["action"], "reject");
        let ready = json!({"kind":"task-tool-outcome","call_id":"saved-call","operation_id":ID,
                           "outcome":"ready","success":true,"rejected":false,"wait_for_children":true});
        let (result, sent) = restored(true, &[unclaimed, fact(ID, "approved"), ready]);
        assert_eq!(result, Ok(Completion::Children));
        assert_eq!(sent[2]["action"], "invoke");
        assert_eq!(sent[3]["completion"], "children");
        assert!(!Completion::Children.allows(&json!({"kind":"receipt"})));
    }

    #[test]
    fn an_unknown_write_never_yields_a_receipt_but_explicit_rejection_does() {
        let outcome = |rejected| Invocation::Ready {
            success: false,
            rejected,
            wait_for_children: false,
        };
        assert!(invocation_result(outcome(false), false, false).is_err());
        assert_eq!(
            invocation_result(outcome(true), false, false),
            Ok(("settle", Completion::Receipt, None))
        );
        assert_eq!(
            invocation_result(outcome(false), true, false),
            Ok(("settle", Completion::Receipt, None))
        );
    }

    #[test]
    fn only_a_closed_approval_without_an_effect_can_be_projected_as_rejected() {
        for state in [
            Approval::Executing,
            Approval::Completed,
            Approval::Failed,
            Approval::OutcomeUnknown,
        ] {
            assert!(rejected_approval(state).is_err());
        }
        assert_eq!(rejected_approval(Approval::Denied), Ok("denied"));
        assert_eq!(rejected_approval(Approval::Expired), Ok("expired"));
        assert_eq!(rejected_approval(Approval::Invalidated), Ok("invalidated"));
    }
}
