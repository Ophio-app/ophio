// SPDX-License-Identifier: Apache-2.0
use crate::{CompanionHub, hub::Inner};
use ports::github::{Github, GithubError, Method};
use protocol::reports::Trail;
use serde_json::Value;
use std::sync::{Arc, Weak};

tokio::task_local! {
    /// Set while Ophio answers a request from a run a schedule started,
    /// or acts on how one ended: then nothing that changes anything on
    /// GitHub goes out with the account, by whichever route asks.
    static FOR_SCHEDULED: bool;
}

/// Runs `work` for a task, refusing every GitHub write in it when a
/// schedule started that task.
pub(crate) async fn acting_for<F: std::future::Future>(scheduled: bool, work: F) -> F::Output {
    FOR_SCHEDULED.scope(scheduled, work).await
}

/// Whether what runs now acts for a task a schedule started.
pub(crate) fn for_scheduled() -> bool {
    FOR_SCHEDULED.try_with(|s| *s).unwrap_or(false)
}

fn refused() -> GithubError {
    GithubError::Refused(crate::scheduled_git::POSTS_NOTHING.into())
}

pub(crate) struct Calls {
    pub inner: Arc<dyn Github>,
    pub hub: Weak<Inner>,
}
impl std::fmt::Debug for Calls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubCalls").finish_non_exhaustive()
    }
}
impl Calls {
    fn record(&self, operation: &str, result: &Result<Value, GithubError>) {
        if let Some(inner) = self.hub.upgrade() {
            let status = match result {
                Ok(_) => 200,
                Err(e) => e.status().unwrap_or(0),
            };
            (CompanionHub { inner }).report_trail(Trail::Github {
                operation: operation.into(),
                status,
            });
        }
    }
}
#[async_trait::async_trait]
impl Github for Calls {
    async fn star_ophio(&self) -> Result<(), GithubError> {
        if for_scheduled() {
            return Err(refused());
        }
        self.inner.star_ophio().await
    }

    async fn report_git(
        &self,
        repository: &str,
        mirror: &std::path::Path,
        operation: ports::github::ReportGit,
    ) -> Result<(), GithubError> {
        use ports::github::ReportGit;
        if for_scheduled() && matches!(operation, ReportGit::Push { .. }) {
            return Err(refused());
        }
        self.inner.report_git(repository, mirror, operation).await
    }
    async fn rest(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, GithubError> {
        if for_scheduled() && method != Method::Get {
            return Err(refused());
        }
        let operation = match method {
            Method::Get => "rest_get",
            Method::Post => "rest_post",
            Method::Patch => "rest_patch",
            Method::Put => "rest_put",
            Method::Delete => "rest_delete",
        };
        let result = self.inner.rest(method, path, body).await;
        self.record(operation, &result);
        result
    }
    async fn graphql(&self, query: &str, variables: Value) -> Result<Value, GithubError> {
        if for_scheduled() && !reads_only(query) {
            return Err(refused());
        }
        let result = self.inner.graphql(query, variables).await;
        self.record("graphql", &result);
        result
    }
}

/// Whether a GraphQL document only asks: no mutation or subscription
/// anywhere in it, ignoring comments.
fn reads_only(query: &str) -> bool {
    let words = (query.lines())
        .map(|line| line.split('#').next().unwrap_or_default())
        .flat_map(|line| line.split(|c: char| !(c.is_alphanumeric() || c == '_')));
    !words
        .into_iter()
        .any(|w| w == "mutation" || w == "subscription")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct Answers(std::sync::Mutex<Vec<String>>);
    #[async_trait::async_trait]
    impl Github for Answers {
        async fn report_git(
            &self,
            _: &str,
            _: &std::path::Path,
            operation: ports::github::ReportGit,
        ) -> Result<(), GithubError> {
            self.0.lock().unwrap().push(format!("{operation:?}"));
            Ok(())
        }
        async fn rest(
            &self,
            method: Method,
            path: &str,
            _: Option<Value>,
        ) -> Result<Value, GithubError> {
            self.0
                .lock()
                .unwrap()
                .push(format!("{} {path}", method.as_str()));
            Ok(Value::Null)
        }
        async fn graphql(&self, query: &str, _: Value) -> Result<Value, GithubError> {
            self.0.lock().unwrap().push(query.into());
            Ok(Value::Null)
        }
    }

    /// Every route to GitHub goes through these calls, so a run a schedule
    /// started can't post by a route the others didn't think of.
    #[tokio::test]
    async fn for_a_scheduled_task_the_account_only_reads() {
        use ports::github::ReportGit;
        let answers = Arc::new(Answers::default());
        let calls = Calls {
            inner: answers.clone(),
            hub: Weak::new(),
        };
        let refused = |r: Result<Value, GithubError>| matches!(r, Err(GithubError::Refused(m)) if m.starts_with("A scheduled run posts nothing on GitHub."));
        acting_for(true, async {
            assert!(calls.rest(Method::Get, "/repos/o/r", None).await.is_ok());
            for method in [Method::Post, Method::Patch, Method::Put, Method::Delete] {
                assert!(refused(calls.rest(method, "/repos/o/r/issues", None).await));
            }
            assert!(
                calls
                    .graphql("query { viewer { login } }", Value::Null)
                    .await
                    .is_ok()
            );
            assert!(refused(
                calls
                    .graphql(
                        "# a comment\n mutation M { addComment { clientMutationId } }",
                        Value::Null
                    )
                    .await
            ));
            assert!(refused(
                calls.graphql("subscription { x }", Value::Null).await
            ));
            let dir = std::path::Path::new("/nonexistent");
            assert!(calls.report_git("o/r", dir, ReportGit::Fetch).await.is_ok());
            let push = ReportGit::Push {
                commit: "c".into(),
                branch: "b".into(),
            };
            let r = calls.report_git("o/r", dir, push).await;
            assert!(matches!(r, Err(GithubError::Refused(_))), "{r:?}");
        })
        .await;
        // Unmarked, and marked for a task no schedule started, it writes.
        assert!(
            calls
                .rest(Method::Post, "/repos/o/r/issues", None)
                .await
                .is_ok()
        );
        acting_for(false, async {
            assert!(
                calls
                    .rest(Method::Post, "/repos/o/r/issues", None)
                    .await
                    .is_ok()
            );
        })
        .await;
        let made = answers.0.lock().unwrap().clone();
        assert_eq!(
            made.iter().filter(|c| c.starts_with("POST")).count(),
            2,
            "{made:?}"
        );
        assert!(
            !made
                .iter()
                .any(|c| c.contains("mutation") || c.starts_with("Push")),
            "{made:?}"
        );
    }
}
