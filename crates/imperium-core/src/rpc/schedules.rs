//! Changes to stored tasks (`schedules.create`, `update`, `enable`, `delete`). A stored task is
//! work agents will do with nobody watching, so each is the user's own call: an agent's command,
//! an MCP caller, a mod's page and a paired phone are refused.
//!
//! On a server no caller can be told from the user ([`Connection::user_only_widening`]), so these
//! stay open to its token holders, and what they store is marked as an agent's.

use imperium_protocol::methods::{
    ScheduleCreate, ScheduleCreateParams, ScheduleDelete, ScheduleDeleteParams, ScheduleEnable,
    ScheduleEnableParams, ScheduleOrigin, ScheduleRow, ScheduleTaskResult, ScheduleUpdate,
    ScheduleUpdateParams,
};

use super::*;
use crate::Scheduler;
use crate::scheduler::TaskError;

impl Connection {
    /// The methods on stored tasks, and `schedules.list` for a paired phone: `None` for any
    /// other method.
    pub(super) fn dispatch_schedules(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        let params = &mut c.params;
        Some(match c.method {
            // A phone sees that a task is there and when it is due, not what it is told or
            // allowed.
            ScheduleList::NAME if self.allowed.is_some() => {
                call::<ScheduleList>(params.take(), |_: ScheduleListParams| {
                    let rows = self.state.scheduler().map(|scheduler| scheduler.list());
                    Ok(ScheduleListResult {
                        schedules: rows
                            .into_iter()
                            .flat_map(|listing| listing.schedules)
                            .map(|row| ScheduleRow { task: None, ..row })
                            .collect(),
                    })
                })
            }
            ScheduleCreate::NAME => {
                call::<ScheduleCreate>(params.take(), |params: ScheduleCreateParams| {
                    self.user_only_widening(false, "create a scheduled task")?;
                    let task = self
                        .running_scheduler()?
                        .create_task(&self.state, params.task, self.task_origin())
                        .map_err(task_error)?;
                    tracing::info!(schedule = %task.id, "a client created a scheduled task");
                    Ok(ScheduleTaskResult { task })
                })
            }
            ScheduleUpdate::NAME => {
                call::<ScheduleUpdate>(params.take(), |params: ScheduleUpdateParams| {
                    self.user_only_widening(false, "change a scheduled task")?;
                    let task = self
                        .running_scheduler()?
                        .update_task(&self.state, &params.id, params.task, self.task_origin())
                        .map_err(task_error)?;
                    tracing::info!(schedule = %task.id, "a client changed a scheduled task");
                    Ok(ScheduleTaskResult { task })
                })
            }
            ScheduleEnable::NAME => {
                call::<ScheduleEnable>(params.take(), |params: ScheduleEnableParams| {
                    self.user_only_widening(false, "switch a scheduled task on or off")?;
                    let task = self
                        .running_scheduler()?
                        .enable_task(&self.state, &params.id, params.enabled)
                        .map_err(task_error)?;
                    tracing::info!(schedule = %task.id, enabled = task.enabled, "a client switched a scheduled task");
                    Ok(ScheduleTaskResult { task })
                })
            }
            ScheduleDelete::NAME => {
                call::<ScheduleDelete>(params.take(), |params: ScheduleDeleteParams| {
                    self.user_only_widening(false, "delete a scheduled task")?;
                    self.running_scheduler()?
                        .delete_task(&self.state, &params.id)
                        .map_err(task_error)?;
                    tracing::info!(schedule = %params.id, "a client deleted a scheduled task");
                    Ok(Accepted {})
                })
            }
            _ => return None,
        })
    }

    fn running_scheduler(&self) -> Result<&Arc<Scheduler>, ErrorObject> {
        self.state
            .scheduler()
            .ok_or_else(|| ErrorObject::new(codes::INTERNAL_ERROR, "the scheduler is not running"))
    }

    /// Whose task this connection makes: the user's only when it is known to be the user.
    fn task_origin(&self) -> ScheduleOrigin {
        if self.is_the_user() {
            ScheduleOrigin::User
        } else {
            ScheduleOrigin::Agent
        }
    }
}

fn task_error(error: TaskError) -> ErrorObject {
    let code = match error {
        TaskError::ReadOnly(_) | TaskError::Save(_) => codes::INTERNAL_ERROR,
        TaskError::NotFound(_) | TaskError::Config { .. } | TaskError::Invalid(_) => {
            codes::INVALID_PARAMS
        }
    };
    ErrorObject::new(code, error.to_string())
}
