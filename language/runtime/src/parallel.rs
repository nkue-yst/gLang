//! VMの所有スレッドが前半を更新する間、常駐スレッドは後半の列のコピーだけを更新する。
use super::{Plan, WIDTH, run_block};
use crate::pool::Pool;
use gvm_bytecode::{Budget, Error, Module, Op};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

pub(super) const BLOCKS: usize = 64;
pub(super) const ROWS: usize = BLOCKS * WIDTH;

enum State {
    Idle,
    Run(usize),
    Stop,
}

struct Job {
    state: State,
    regs: Vec<u32>,
    masks: Vec<u64>,
    columns: Vec<u32>,
    removed: [u64; BLOCKS],
    cost: Option<u64>,
}

impl Job {
    fn run(&mut self, plan: &Plan) -> Option<u64> {
        self.masks[..plan.steps.len()].fill(0);
        let mut fuel = u64::MAX;
        for (block, removed) in self.removed.iter_mut().enumerate() {
            let start = block * WIDTH;
            for (word, field) in plan.fields.iter().enumerate() {
                if field.read {
                    let src = word * ROWS + start;
                    self.regs[word * WIDTH..(word + 1) * WIDTH]
                        .copy_from_slice(&self.columns[src..src + WIDTH]);
                }
            }

            *removed = run_block(plan, &mut self.regs, &mut self.masks, u64::MAX, &mut fuel)?;
            for (word, field) in plan.fields.iter().enumerate() {
                if field.written {
                    let dst = word * ROWS + start;
                    // 削除予定の個体は確定前の値を残し、後続の失敗時も通常実行と合わせる。
                    let values = &self.regs[word * WIDTH..(word + 1) * WIDTH];
                    if *removed == 0 {
                        self.columns[dst..dst + WIDTH].copy_from_slice(values);
                    } else {
                        super::lanes(!*removed, |lane| self.columns[dst + lane] = values[lane]);
                    }
                }
            }
        }
        Some(u64::MAX - fuel)
    }
}

struct Shared {
    plans: Vec<Plan>,
    job: Mutex<Job>,
    changed: Condvar,
}

impl Shared {
    fn serve(&self) {
        let mut job = self.job.lock().unwrap();
        loop {
            match job.state {
                State::Idle => job = self.changed.wait(job).unwrap(),
                State::Stop => return,
                State::Run(index) => {
                    job.cost = job.run(&self.plans[index]);
                    job.state = State::Idle;
                    self.changed.notify_one();
                }
            }
        }
    }
}

// 命令表は通常実行と補助スレッドで共有し、同じ内容を二重に保持しない。
pub(crate) enum Plans {
    Local(Vec<Plan>),
    Shared(Worker),
}

impl Plans {
    pub(crate) fn prepare(
        module: &Module,
        offsets: &[Vec<usize>],
        mut plans: Vec<Plan>,
        budget: &mut Budget,
    ) -> Self {
        match Worker::prepare(module, offsets, &mut plans, budget) {
            Some(worker) => Self::Shared(worker),
            None => Self::Local(plans),
        }
    }

    pub(crate) fn get(&self, index: usize, op: Op) -> Option<(&Plan, Option<&Worker>)> {
        match self {
            Self::Local(plans) => plans.get(index).map(|plan| (plan, None)),
            Self::Shared(worker) => Some((
                &worker.shared.plans[index],
                (op == Op::ParallelFor).then_some(worker),
            )),
        }
    }
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.job.lock().unwrap().state = State::Stop;
        self.shared.changed.notify_one();
        self.thread.take().unwrap().join().unwrap();
    }
}

impl Worker {
    // 大きなparallel_forがある場合だけ補助領域を確保する。予算を超えたら通常の幅64で実行する。
    fn prepare(
        module: &Module,
        offsets: &[Vec<usize>],
        plans: &mut Vec<Plan>,
        budget: &mut Budget,
    ) -> Option<Self> {
        if plans.is_empty() {
            return None;
        }
        let mut words = 0;
        let mut registers = 0;
        let mut steps = 0;
        for i in module.functions.iter().flat_map(|f| &f.code) {
            if i.op == Op::ParallelFor
                && module.pools[usize::from(i.a)].capacity as usize >= 2 * ROWS
            {
                let index = usize::from(i.b);
                words = words.max(plans[index].fields.len());
                registers = registers.max(*offsets[index].last().unwrap());
                steps = steps.max(plans[index].steps.len());
            }
        }
        if steps == 0 || thread::available_parallelism().ok()?.get() < 2 {
            return None;
        }

        // 追加領域の予約とスレッド生成の両方が成功した場合だけ所有量を確定する。
        let mut extra = Budget::new(budget.limit - budget.used);
        extra
            .charge(size_of::<Shared>() + 2 * size_of::<usize>())
            .ok()?;
        let mut zeros = |n| -> Result<Vec<u32>, Error> {
            let mut values = extra.vector(n)?;
            values.resize(n, 0);
            Ok(values)
        };
        let regs = zeros(registers.checked_mul(WIDTH)?).ok()?;
        let columns = zeros(words.checked_mul(ROWS)?).ok()?;
        let mut masks = extra.vector(steps).ok()?;
        masks.resize(steps, 0);
        let shared = Arc::new(Shared {
            plans: std::mem::take(plans),
            job: Mutex::new(Job {
                state: State::Idle,
                regs,
                masks,
                columns,
                removed: [0; BLOCKS],
                cost: None,
            }),
            changed: Condvar::new(),
        });
        let other = Arc::clone(&shared);
        let Ok(thread) = thread::Builder::new().spawn(move || other.serve()) else {
            *plans = Arc::into_inner(shared).unwrap().plans;
            return None;
        };
        budget.charge(extra.used).unwrap();
        Some(Self {
            shared,
            thread: Some(thread),
        })
    }

    #[cfg(test)]
    pub(crate) fn completed_job(&self) -> bool {
        self.shared.job.lock().unwrap().cost.is_some()
    }

    pub(super) fn start(&self, index: usize, pool: &Pool, start: usize, captures: &[u32]) {
        let plan = &self.shared.plans[index];
        let mut job = self.shared.job.lock().unwrap();
        for (word, field) in plan.fields.iter().enumerate() {
            if field.read {
                pool.read_block(
                    word,
                    start,
                    &mut job.columns[word * ROWS..(word + 1) * ROWS],
                );
            }
        }
        // 捕捉値への書込みは検証時に拒否するため、全ブロックで使い回せる。
        for (word, value) in captures.iter().enumerate() {
            let dst = (plan.fields.len() + word) * WIDTH;
            job.regs[dst..dst + WIDTH].fill(*value);
        }
        job.state = State::Run(index);
        self.shared.changed.notify_one();
    }

    pub(super) fn finish(
        &self,
        plan: &Plan,
        pool: &mut Pool,
        start: usize,
        commit: bool,
    ) -> Option<u64> {
        let job = self.shared.job.lock().unwrap();
        let job = self
            .shared
            .changed
            .wait_while(job, |j| matches!(j.state, State::Run(_)))
            .unwrap();
        let cost = job.cost?;
        if commit {
            for (block, removed) in job.removed.iter().enumerate() {
                pool.set_removals(start + block * WIDTH, *removed);
            }
            for (word, field) in plan.fields.iter().enumerate() {
                if field.written {
                    pool.write_block(word, start, &job.columns[word * ROWS..(word + 1) * ROWS]);
                }
            }
        }
        Some(cost)
    }
}
