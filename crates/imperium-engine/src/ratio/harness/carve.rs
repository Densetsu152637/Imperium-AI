//! A harness subagent's budget, carved from the frame that started it.

use super::*;

/// The budget kinds a harness subagent's budget is carved in from the frame that started it:
/// what its model calls spend, which its turn counts.
const CARVED: [BudgetKind; 3] = [BudgetKind::Tokens, BudgetKind::Cost, BudgetKind::ModelCalls];

/// The most shares a frame's remaining budget is split into for a subagent's turn without a
/// budget of its own: its share is what the frame has left over min(width, this), so a frame
/// with little left (8 model calls under the default width 16) still funds one.
const MAX_SHARES: u64 = 4;

/// Held while a turn reads what a frame has left and holds its carve, so carves made at once
/// never see the same remainder (Ratio's own admissions are outside it: see `docs/05`).
static CARVING: Mutex<()> = Mutex::new(());

/// The budget ledger of the harness frame a tool call was made in (Ratio's own, for the
/// evaluation that made it), so a subagent the call starts is charged to that frame.
#[derive(Debug, Clone)]
pub struct FrameLedger {
    pub ledgers: Ledgers,
    pub node: NodeId,
    /// The frame's width limit: by default a subagent's turn takes this share of what the
    /// frame has left.
    pub width: u32,
}

/// The frame a harness subagent's run (its turns until it reports) is charged to: the frame of
/// the call that started or resumed it, and whether a carved kind was capped on that frame's
/// path when the call was made (a frame that closed since keeps the answer).
#[derive(Debug, Clone)]
pub struct RunFrame {
    pub(super) ledger: FrameLedger,
    capped: bool,
}

impl RunFrame {
    #[must_use]
    pub fn new(ledger: FrameLedger) -> RunFrame {
        let left = ledger.ledgers.remaining(ledger.node);
        let capped = CARVED.iter().any(|&kind| left.get(kind).is_some());
        RunFrame { ledger, capped }
    }
}

/// The amount of `kind` in `amounts`.
fn amount(amounts: &Amounts, kind: BudgetKind) -> u64 {
    match kind {
        BudgetKind::Tokens => amounts.tokens,
        BudgetKind::Cost => amounts.cost,
        BudgetKind::ModelCalls => amounts.model_calls,
        BudgetKind::Steps => amounts.steps,
        BudgetKind::ToolCalls => amounts.tool_calls,
        BudgetKind::Wall => 0,
    }
}

/// A harness subagent's budget: what `spawn_agent`'s `budget` gave it for its whole life, and
/// what it has spent of that. Each turn runs capped at the least of what it has left of that
/// budget and its share of what the frame charged for the turn has left (by default
/// `1 / width` of it), holds that on the frame's ledger (and its ancestors') while it runs,
/// and is charged what it spent when it ends, the rest given back. A frame's children
/// together never spend more than its cap, several can run at once, and the frame keeps budget
/// for its own calls. Nothing is held when no carved kind is capped on the frame's path.
#[derive(Debug, Default)]
pub struct Carve {
    given: Caps,
    pub(super) spent: Mutex<Amounts>,
}

impl Carve {
    /// A carve of `given` (only its tokens, cost and model calls count; `Caps::NONE`: no budget
    /// of its own, only a share of each frame it runs under).
    #[must_use]
    pub fn new(given: Caps) -> Carve {
        Carve {
            given,
            spent: Mutex::default(),
        }
    }

    /// Whether a subagent started now from `frame` gets a budget it can run on.
    ///
    /// # Errors
    ///
    /// The budget asks for more than the frame has left, or the frame has too little left for
    /// a share.
    pub fn check(&self, frame: Option<&RunFrame>) -> Result<(), String> {
        if let Some(frame) = frame.filter(|frame| frame.capped) {
            let left = frame.ledger.ledgers.remaining(frame.ledger.node);
            for kind in CARVED {
                if let (Some(given), Some(left)) = (self.given.get(kind), left.get(kind))
                    && given > left
                {
                    return Err(format!(
                        "its budget asks for {given} {} and the frame has {left} left",
                        kind.name()
                    ));
                }
            }
        }
        self.plan(frame).map(|_| ())
    }

    /// The caps one turn charged to `frame` runs with.
    fn plan(&self, frame: Option<&RunFrame>) -> Result<Caps, String> {
        let spent = *self.spent.lock().unwrap_or_else(PoisonError::into_inner);
        let left = frame
            .filter(|frame| frame.capped)
            .map(|frame| frame.ledger.ledgers.remaining(frame.ledger.node));
        let shares = frame.map_or(MAX_SHARES, |frame| {
            u64::from(frame.ledger.width).clamp(1, MAX_SHARES)
        });
        let mut caps = Caps::NONE;
        for kind in CARVED {
            let own = self
                .given
                .get(kind)
                .map(|given| given.saturating_sub(amount(&spent, kind)));
            if own == Some(0) {
                return Err(format!("it has spent its budget of {}", kind.name()));
            }
            let share = left.and_then(|left| left.get(kind)).map(|left| match own {
                // A budget of its own is taken whole, within what the frame has left.
                Some(own) => own.min(left),
                None => left / shares,
            });
            if share == Some(0) {
                return Err(format!(
                    "the harness frame it is charged to has too little {} left for a subagent's \
                     share",
                    kind.name()
                ));
            }
            caps.set(kind, share.or(own));
        }
        Ok(caps)
    }

    /// The budget for one turn charged to `frame`: held on the frame's ledger when a carved
    /// kind is capped there.
    pub(super) fn begin(self: &Arc<Self>, frame: Option<&RunFrame>) -> Result<CarveHold, String> {
        // What is left is read and the carve held as one step.
        let _carving = CARVING.lock().unwrap_or_else(PoisonError::into_inner);
        let caps = self.plan(frame)?;
        let held = match frame.filter(|frame| frame.capped) {
            Some(frame) => {
                let amounts = Amounts {
                    tokens: caps.tokens.unwrap_or(0),
                    cost: caps.cost.unwrap_or(0),
                    model_calls: caps.model_calls.unwrap_or(0),
                    ..Amounts::default()
                };
                let reservation = frame
                    .ledger
                    .ledgers
                    .hold(frame.ledger.node, amounts, None)
                    .ok_or(
                        "the harness frame it is charged to has closed; resume it from a frame \
                         that is running",
                    )?;
                Some((frame.ledger.ledgers.clone(), reservation))
            }
            None => None,
        };
        Ok(CarveHold {
            carve: Arc::clone(self),
            held,
            caps,
            done: false,
        })
    }
}

/// A turn's charge, as its own run and the carve count it.
fn add(spent: &mut Amounts, more: &Amounts) {
    spent.tokens = spent.tokens.saturating_add(more.tokens);
    spent.cost = spent.cost.saturating_add(more.cost);
    spent.model_calls = spent.model_calls.saturating_add(more.model_calls);
}

/// One turn's carve: its cap, and the reservation it is charged against.
pub(super) struct CarveHold {
    carve: Arc<Carve>,
    pub(super) held: Option<(Ledgers, Reservation)>,
    pub(super) caps: Caps,
    /// Charged already.
    done: bool,
}

impl CarveHold {
    /// Charges what the turn spent (to the frame and to the subagent's own budget) and gives
    /// the rest back.
    pub(super) fn complete(mut self, spent: Amounts) {
        self.charge(Some(spent));
    }

    /// `None`: what the turn spent is not known, so all it held is charged.
    fn charge(&mut self, spent: Option<Amounts>) {
        let held = self.held.take();
        let spent =
            spent.unwrap_or_else(|| held.as_ref().map_or_else(Amounts::default, |(_, r)| r.held));
        if let Some((ledgers, reservation)) = held {
            let _ = ledgers.complete(&reservation, spent);
        }
        add(
            &mut self
                .carve
                .spent
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            &spent,
        );
        self.done = true;
    }
}

impl Drop for CarveHold {
    fn drop(&mut self) {
        // A turn dropped before it completed (towards "spent more", as Ratio's own ledgers
        // lean).
        if !self.done {
            self.charge(None);
        }
    }
}
