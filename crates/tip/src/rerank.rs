//! 重排：打完一個音節後，在背景執行緒比較前幾名候選句，再更新組字區。
//!
//! 按鍵最多等候 `WAIT`，通常在這之前就有結果，所以畫面只更新一次。
//! 來不及時先顯示中文模型的結果，再用計時器檢查。結果晚到、而輸入已經改變時，由 `Editor::reranked` 丟棄。
use super::*;
use engine::{Cache, Decoder, Job, RerankModel, Reranked};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_millis(25);
/// 晚到的結果隔多久檢查一次，與最多檢查幾次
const POLL_MS: u32 = 15;
const MAX_POLLS: u32 = if cfg!(test) { 1000 } else { 60 }; // 測試要在很慢的機器上也等得到結果
/// 這段時間沒有打字，就釋放算過的字佔用的記憶體
const IDLE: Duration = Duration::from_secs(20);

enum Task {
    /// 開始打一段字：先計算前文
    Warm(Vec<char>),
    Rerank(Job),
}

/// 沒有值得更換的句子時，結果是 None
type Answer = (Option<Reranked>, Duration);

struct Worker {
    tasks: Sender<Task>,
    answers: Receiver<Answer>,
}

#[derive(Default)]
pub(super) struct Rerank {
    worker: RefCell<Option<Worker>>,
    /// 還沒回覆的重排數
    waiting: Cell<u32>,
    polls: Cell<u32>,
    /// 上一次超過 WAIT：這台電腦來不及，不再讓按鍵等候
    slow: Cell<bool>,
}

fn shared_rerank() -> Option<&'static RerankModel> {
    static MODEL: OnceLock<Option<RerankModel>> = OnceLock::new();
    MODEL.get_or_init(|| load_model("rerank.bin", env!("CY_RERANK_FILE"), RerankModel::load)).as_ref()
}

/// 背景執行緒。`Core` 停用時 Sender 消失，迴圈就結束。DLL 已經由 `pin_module` 固定，不會先被卸載
fn work(tasks: Receiver<Task>, answers: Sender<Answer>) {
    let (Some(model), Some(words)) = (shared_rerank(), shared_model()) else { return };
    let dec = Decoder { model: words, user: Some(shared_user()) };
    let mut cache = Cache::default();
    loop {
        let task = match tasks.recv_timeout(IDLE) {
            Ok(t) => t,
            Err(RecvTimeoutError::Timeout) => {
                cache = Cache::default();
                let Ok(t) = tasks.recv() else { return };
                t
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match task {
            Task::Warm(before) => model.warm(&mut cache, &before),
            Task::Rerank(job) => {
                let start = Instant::now();
                let r = job.run(&dec, model, &mut cache);
                if answers.send((r, start.elapsed())).is_err() {
                    return;
                }
            }
        }
    }
}

impl Rerank {
    /// 沒有模型、或執行緒已經結束時為 false
    fn send(&self, task: Task) -> bool {
        let mut worker = self.worker.borrow_mut();
        let w = worker.get_or_insert_with(|| {
            let ((tasks, rx), (tx, answers)) = (channel(), channel());
            // 建立失敗時 rx 消失，之後的 send 都會失敗，川頁只用中文模型
            _ = thread::Builder::new().name("chuanye-rerank".into()).spawn(move || work(rx, tx));
            Worker { tasks, answers }
        });
        w.tasks.send(task).is_ok()
    }

    /// 等候最新的結果；較舊的結果已經過期，直接丟棄
    fn receive(&self, wait: Duration) -> Option<Reranked> {
        let worker = self.worker.borrow();
        let w = worker.as_ref()?;
        let until = Instant::now() + wait;
        while self.waiting.get() > 0 {
            match w.answers.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok((r, took)) => {
                    self.waiting.set(self.waiting.get() - 1);
                    self.slow.set(took > WAIT);
                    if self.waiting.get() == 0 {
                        return r;
                    }
                }
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => self.waiting.set(0),
            }
        }
        None
    }

    pub(super) fn stop(&self) {
        self.worker.take();
        self.waiting.set(0);
    }
}

impl Core {
    fn reranks(&self) -> bool {
        self.cfg.borrow().ed.rerank
    }

    /// 剛開始打一段字：讀取前文，並先交給背景執行緒計算
    pub(super) fn read_before(self: &Rc<Self>, c: &ITfContext) {
        if !self.reranks() {
            return;
        }
        let ctx = c.clone();
        _ = self.session(c, TF_ES_SYNC | TF_ES_READ, move |core, ec| {
            let before = core.text_before(ec, &ctx, true).unwrap_or_default();
            core.ed(|e| e.set_before(&before));
            core.rerank.send(Task::Warm(before.chars().collect()));
            Ok(())
        });
    }

    /// 打完一個音節時重排。在更新文件之前呼叫
    pub(super) fn rerank(self: &Rc<Self>, c: &ITfContext) {
        let Some(job) = self.ed(|e| e.rerank_job()) else { return };
        if !self.rerank.send(Task::Rerank(job)) {
            return;
        }
        self.rerank.waiting.set(self.rerank.waiting.get() + 1);
        let wait = if self.rerank.slow.get() { Duration::ZERO } else { WAIT };
        if let Some(r) = self.rerank.receive(wait) {
            self.ed(|e| e.reranked(r));
        } else if self.rerank.waiting.get() > 0 {
            self.rerank.polls.set(0);
            self.win.wake_after(hint::window_of(c), POLL_MS);
        }
    }

    /// 計時器：套用晚到的結果
    pub(super) fn rerank_late(self: &Rc<Self>) {
        let Some(c) = self.current_context() else { return };
        if let Some(r) = self.rerank.receive(Duration::ZERO) {
            if self.ed(|e| e.reranked(r)) {
                self.sync(&c);
            }
        } else if self.rerank.waiting.get() > 0 && self.rerank.polls.get() < MAX_POLLS {
            self.rerank.polls.set(self.rerank.polls.get() + 1);
            self.win.wake_after(hint::window_of(&c), POLL_MS);
        }
    }
}
#[cfg(test)]
pub(super) fn available() -> bool {
    shared_rerank().is_some()
}
#[cfg(test)]
impl Rerank {
    pub(super) fn running(&self) -> bool {
        self.worker.borrow().is_some()
    }
    /// 模擬很慢的電腦：按鍵不等候
    pub(super) fn never_wait(&self) {
        self.slow.set(true);
    }
    pub(super) fn waiting(&self) -> u32 {
        self.waiting.get()
    }
}
