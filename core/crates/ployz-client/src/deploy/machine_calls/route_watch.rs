use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use ployz_core::{LiveRoutesRead, RouteQuestion, RoutesRead, RpcError};
use ployz_decide::route_rounds::Questions;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use super::{Observer, answer_of};
use crate::deploy::cleanup::ACK_POLL;

#[derive(Default)]
pub struct RouteWatch {
    observers: Mutex<BTreeMap<Observer, Reads>>,
}

#[derive(Default)]
struct Reads {
    open: Weak<Batch>,
    next: Arc<tokio::sync::Mutex<Option<Instant>>>,
}

struct Batch {
    questions: Mutex<Questions<RouteQuestion>>,
    answers: OnceCell<Result<BTreeMap<RouteQuestion, RoutesRead>, RpcError>>,
}

impl Reads {
    fn join(&mut self, question: &RouteQuestion) -> Arc<Batch> {
        if let Some(batch) = self.open.upgrade()
            && batch
                .questions
                .lock()
                .expect("route questions")
                .join(question.clone())
        {
            return batch;
        }
        let batch = Arc::new(Batch {
            questions: Mutex::new(Questions::first(question.clone())),
            answers: OnceCell::new(),
        });
        self.open = Arc::downgrade(&batch);
        batch
    }
}

impl RouteWatch {
    pub async fn read<Sent>(
        &self,
        observer: Observer,
        question: &RouteQuestion,
        send: impl FnOnce(Vec<RouteQuestion>) -> Sent,
    ) -> Result<RoutesRead, RpcError>
    where
        Sent: Future<Output = Result<LiveRoutesRead, RpcError>>,
    {
        let (batch, next) = {
            let mut observers = self.observers.lock().expect("route watch");
            let reads = observers.entry(observer).or_default();
            (reads.join(question), Arc::clone(&reads.next))
        };
        // If a sender is cancelled, another waiter initializes the cell. The
        // per-observer lock spans the RPC, including retries of frozen batches.
        let answers = batch
            .answers
            .get_or_init(|| async {
                let mut next = next.lock().await;
                if let Some(at) = *next {
                    tokio::time::sleep_until(at).await;
                }
                tokio::task::yield_now().await;
                let questions: Vec<_> = batch
                    .questions
                    .lock()
                    .expect("route questions")
                    .send()
                    .iter()
                    .cloned()
                    .collect();
                *next = Some(Instant::now() + ACK_POLL);
                let read = send(questions.clone()).await?;
                questions
                    .into_iter()
                    .enumerate()
                    .map(|(index, question)| Ok((question, answer_of(&read, index)?)))
                    .collect()
            })
            .await;
        Ok(answers
            .as_ref()
            .map_err(Clone::clone)?
            .get(question)
            .expect("a batch answers each question")
            .clone())
    }
}

#[cfg(test)]
#[path = "route_watch_tests.rs"]
mod tests;
