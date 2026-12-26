//! Give a leased server's inference errors back to the local runtime.

use std::fmt;
use std::sync::Arc;

use imperium_api::LocalFailureReporter;
use imperium_models::{
    ChatClient, ChatFuture, ChatRequest, ModelError, RawRequest, RequestSeam, SeamFuture, SeamSupport,
    StreamDelta, Tokenizer,
};

pub(super) fn observe(
    client: Arc<dyn ChatClient>,
    reporter: Option<LocalFailureReporter>,
) -> Arc<dyn ChatClient> {
    match reporter {
        Some(report) => Arc::new(ObservedClient { client, report }),
        None => client,
    }
}

struct ObservedClient {
    client: Arc<dyn ChatClient>,
    report: LocalFailureReporter,
}

impl fmt::Debug for ObservedClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObservedClient").finish_non_exhaustive()
    }
}

impl ObservedClient {
    fn failure(&self, error: ModelError) -> ModelError {
        if let ModelError::Status {
            status: 500..=599,
            body,
            ..
        } = &error
            && let Some(recovery) = (self.report)(body)
        {
            return ModelError::NoAnswer(recovery);
        }
        error
    }
}

impl ChatClient for ObservedClient {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            self.client
                .stream(request, on_text)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            self.client
                .stream_deltas(request, on_delta)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            self.client
                .stream_seam(request, seam, on_delta)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn stream_raw<'a>(
        &'a self,
        request: RawRequest<'a>,
        seam: &'a RequestSeam,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            self.client
                .stream_raw(request, seam, on_text)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        self.client.tokenizer()
    }

    fn seam_support(&self) -> SeamSupport {
        self.client.seam_support()
    }
}
