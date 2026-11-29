use alloc::{collections::VecDeque, vec::Vec};
use serverlib::abi::{
    IPC_EVENT_COMPLETION, IPC_EVENT_REQUEST, IpcEvent, KERNEL_SENDER_ID, Message,
};

use crate::{errno::Errno, structures::Counter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestState {
    Queued,
    Delivered,
    // Kernel-originated replies remain here until the kernel collects them.
    Completed { result: usize, reply_length: usize },
}

#[derive(Debug)]
pub struct Request {
    pub id: usize,
    pub message: Message,
    pub state: RequestState,
    // Owned storage for kernel-originated payloads, also retained for replies.
    pub kernel_data: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestKey {
    pub destination: usize,
    pub id: usize,
}

// Shared bookkeeping for a blocking call and an asynchronous send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Outgoing {
    pub key: RequestKey,
    pub completion: Option<usize>,
}

impl Outgoing {
    fn new(key: RequestKey) -> Self {
        Self {
            key,
            completion: None,
        }
    }

    fn is_active(&self, key: RequestKey) -> bool {
        self.key == key && self.completion.is_none()
    }

    fn complete(&mut self, key: RequestKey, result: usize) -> bool {
        if !self.is_active(key) {
            return false;
        }
        self.completion = Some(result);
        true
    }
}

#[derive(Debug, Default)]
enum EventKind {
    #[default]
    Request,
    Completion,
}

#[derive(Debug, Default)]
pub struct IpcState {
    pub(crate) inbox: Inbox,
    pub(crate) outbox: Outbox,
    call: Option<Outgoing>,
    next_event: EventKind,
}

#[derive(Debug, Default)]
pub(crate) struct Inbox {
    requests: VecDeque<Request>,
}

#[derive(Debug, Default)]
pub(crate) struct Outbox {
    requests: VecDeque<Outgoing>,
}

impl IpcState {
    // Select without consuming, alternating kinds when both are ready.
    pub fn get_pending_event(&self) -> Option<IpcEvent> {
        let request = self.inbox.pending_request_event();
        let completion = self.outbox.pending_completion_event();
        match self.next_event {
            EventKind::Request => request.or(completion),
            EventKind::Completion => completion.or(request),
        }
    }

    // Commit only after successful copy-out; failures leave the event pending.
    pub fn mark_event_delivered(&mut self, event: IpcEvent) {
        match event.kind {
            IPC_EVENT_REQUEST => {
                if let Some(request) = self.inbox.get_mut(event.id) {
                    request.state = RequestState::Delivered;
                }
                self.next_event = EventKind::Completion;
            }
            IPC_EVENT_COMPLETION => {
                self.outbox.remove(event.id);
                self.next_event = EventKind::Request;
            }
            _ => {}
        }
    }

    pub(crate) fn pending_call(&self) -> Option<&Outgoing> {
        self.call.as_ref()
    }

    // Track the sole blocking call, rejecting a second unfinished call.
    pub fn start_call(&mut self, destination: usize, id: usize) -> Result<(), Errno> {
        if self.call.is_some() {
            return Err(Errno::EAGAIN);
        }
        self.call = Some(Outgoing::new(RequestKey { destination, id }));
        Ok(())
    }

    // Clear call bookkeeping only when destination and ID match.
    pub fn finish_call(&mut self, destination: usize, id: usize) -> bool {
        if self.call.as_ref().map(|call| call.key) != Some(RequestKey { destination, id }) {
            return false;
        }
        self.call = None;
        true
    }

    // Record a result once and report whether a caller should wake.
    pub fn complete_outgoing(&mut self, key: RequestKey, result: usize) -> bool {
        if let Some(call) = self.call.as_mut() {
            if call.complete(key, result) {
                return true;
            }
        }
        self.outbox.complete(key.destination, key.id, result)
    }

    // A completed or cancelled operation no longer permits payload access.
    pub fn outgoing_active(&self, key: RequestKey) -> bool {
        self.call.as_ref().is_some_and(|call| call.is_active(key))
            || self.outbox.is_active(key.destination, key.id)
    }
}

impl Inbox {
    // Stamp identity and normalize kernel payloads before publishing the request.
    pub(crate) fn enqueue(
        &mut self,
        id: usize,
        sender: usize,
        mut message: Message,
        data: Option<Vec<u8>>,
    ) -> Result<(), Errno> {
        if data.is_some() && sender != KERNEL_SENDER_ID {
            return Err(Errno::EINVAL);
        }
        if let Some(data) = data.as_ref() {
            message.args[2] = data.len();
        }
        // Kernel payloads are accessed by request ID, never by a wire pointer.
        if sender == KERNEL_SENDER_ID {
            message.args[1] = 0;
        }
        self.requests.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
        message.sender = sender;
        self.requests.push_back(Request {
            id,
            message,
            state: RequestState::Queued,
            kernel_data: data,
        });
        Ok(())
    }

    fn pending_request_event(&self) -> Option<IpcEvent> {
        let request = self
            .requests
            .iter()
            .find(|request| request.state == RequestState::Queued)?;
        Some(IpcEvent {
            kind: IPC_EVENT_REQUEST,
            id: request.id,
            result: 0,
            message: request.message,
        })
    }

    pub(crate) fn get(&self, id: usize) -> Option<&Request> {
        self.requests.iter().find(|request| request.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: usize) -> Option<&mut Request> {
        self.requests.iter_mut().find(|request| request.id == id)
    }

    // Also returns owned payload storage when completion or cancellation reaps it.
    pub(crate) fn remove(&mut self, id: usize) -> Option<Request> {
        let index = self.requests.iter().position(|request| request.id == id)?;
        self.requests.remove(index)
    }
}

impl Outbox {
    pub(crate) fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    // Reserve completion storage before the transport publishes the request.
    pub(crate) fn push(&mut self, destination: usize, id: usize) -> Result<(), Errno> {
        self.requests.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
        self.requests
            .push_back(Outgoing::new(RequestKey { destination, id }));
        Ok(())
    }

    pub(crate) fn is_active(&self, destination: usize, id: usize) -> bool {
        let key = RequestKey { destination, id };
        self.requests.iter().any(|request| request.is_active(key))
    }

    // Completion must not allocate or overwrite an earlier result.
    pub(crate) fn complete(&mut self, destination: usize, id: usize, result: usize) -> bool {
        let key = RequestKey { destination, id };
        let Some(request) = self.requests.iter_mut().find(|request| request.key == key) else {
            return false;
        };
        request.complete(key, result)
    }

    fn pending_completion_event(&self) -> Option<IpcEvent> {
        self.requests.iter().find_map(|request| {
            request.completion.map(|result| IpcEvent {
                kind: IPC_EVENT_COMPLETION,
                id: request.key.id,
                result,
                message: Message::default(),
            })
        })
    }

    // Discard an active request or an unconsumed completion by ID.
    pub(crate) fn remove(&mut self, id: usize) -> Option<RequestKey> {
        let index = self
            .requests
            .iter()
            .position(|request| request.key.id == id)?;
        self.requests.remove(index).map(|request| request.key)
    }

    pub(crate) fn pop(&mut self) -> Option<RequestKey> {
        self.requests.pop_front().map(|request| request.key)
    }
}

// Allocate a non-reused request ID that fits the syscall success range.
pub(super) fn next_request_id(ids: &mut Counter) -> Result<usize, Errno> {
    ids.next()
        .filter(|id| *id <= isize::MAX as usize)
        .ok_or(Errno::EOVERFLOW)
}
