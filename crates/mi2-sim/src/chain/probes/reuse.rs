//! One idle set of deterministic source prices per desktop cache. Two
//! overlapping jobs must never wait on each other's cancellable probes.
use super::{ProbeBook, SharedCaches};
use crate::runner::SimJobToken;
use mi2_data::{GameCatalog, profile::PlayerProfile};
use std::sync::{Arc, Mutex, Weak};

struct Idle {
    catalog: Weak<()>,
    profile: PlayerProfile,
    prices: Arc<SharedCaches>,
}

#[derive(Default)]
struct State {
    generation: u64,
    idle: Option<Idle>,
}

#[derive(Default)]
pub(crate) struct PricePool(Mutex<State>);

impl std::fmt::Debug for PricePool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PricePool").finish_non_exhaustive()
    }
}

impl PricePool {
    pub(crate) fn clear(&self) {
        let mut state = match self.0.lock() {
            Ok(g) => g,
            Err(e) => {
                self.0.clear_poison();
                e.into_inner()
            }
        };
        state.generation = state.generation.wrapping_add(1);
        state.idle = None;
    }

    pub(crate) fn checkout<'a>(
        &'a self,
        catalog: &'a Arc<GameCatalog>,
        profile: &'a PlayerProfile,
        token: &'a SimJobToken,
    ) -> Lease<'a> {
        self.checkout_ref(catalog.as_ref(), profile, token)
    }

    pub(crate) fn checkout_ref<'a>(
        &'a self,
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        token: &'a SimJobToken,
    ) -> Lease<'a> {
        let (idle, generation) = {
            let mut state = match self.0.lock() {
                Ok(g) => g,
                Err(e) => {
                    let mut g = e.into_inner();
                    g.generation = g.generation.wrapping_add(1);
                    g.idle = None;
                    self.0.clear_poison();
                    g
                }
            };
            (state.idle.take(), state.generation)
        };
        let mut book = ProbeBook::for_job(token);
        let cat_id = catalog.identity.downgrade();
        if let Some(idle) = idle
            && idle.catalog.ptr_eq(&cat_id)
            && idle.profile == *profile
        {
            book.shared = idle.prices;
        }
        Lease {
            pool: self,
            generation,
            catalog,
            profile,
            token,
            book,
        }
    }
}

pub(crate) struct Lease<'a> {
    pool: &'a PricePool,
    generation: u64,
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    token: &'a SimJobToken,
    book: ProbeBook,
}

impl std::ops::Deref for Lease<'_> {
    type Target = ProbeBook;

    fn deref(&self) -> &ProbeBook {
        &self.book
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        // A cancellation can interrupt a fixed-seed probe midway. Discard
        // that job's whole set, including any prices it borrowed.
        if self.token.is_cancelled() || std::thread::panicking() {
            return;
        }
        let idle = Idle {
            catalog: self.catalog.identity.downgrade(),
            profile: self.profile.clone(),
            prices: Arc::clone(&self.book.shared),
        };
        let mut state = match self.pool.0.lock() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.generation = g.generation.wrapping_add(1);
                g.idle = None;
                self.pool.0.clear_poison();
                g
            }
        };
        if state.generation == self.generation {
            state.idle = Some(idle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::probes::{skill, tests::request};
    use crate::skills::{SkillActionTarget, SkillTrialOutcome};
    use mi2_data::profile::SkillLoadout;
    use std::cell::Cell;

    #[test]
    fn only_finished_jobs_on_the_same_catalog_and_profile_reuse_prices() {
        let pool = PricePool::default();
        let catalog = Arc::new(GameCatalog::default());
        let mut req = request();
        let token = SimJobToken::new();
        let calls = Cell::new(0);
        let run = |job: &Lease<'_>| {
            assert!(job.excluded_skills.is_empty() && job.avoided_sources.is_empty());
            let mut req = request();
            req.profile = job.profile.clone();
            skill(
                Some(&job.scope(job.catalog, &req)),
                &SkillActionTarget::Mining {
                    recipe_id: "Copper".into(),
                },
                &SkillLoadout::default(),
                false,
                || {
                    calls.set(calls.get() + 1);
                    SkillTrialOutcome {
                        actions_completed: calls.get(),
                        ..Default::default()
                    }
                },
            )
            .sample
            .actions_completed
        };
        {
            let mut first = pool.checkout(&catalog, &req.profile, &token);
            assert_eq!(run(&first), 1);
            first.book.excluded_skills.insert("Fishing".into());
            first.book.avoided_sources.insert("bad".into());
            let overlap = pool.checkout(&catalog, &req.profile, &token);
            assert_eq!(run(&overlap), 2);
        }
        let again = || pool.checkout(&catalog, &req.profile, &token);
        assert_eq!(run(&again()), 1);
        let cancel = SimJobToken::new();
        {
            let interrupted = pool.checkout(&catalog, &req.profile, &cancel);
            assert_eq!(run(&interrupted), 1);
            cancel.cancel();
        }
        assert_eq!(run(&again()), 3);
        {
            let prior = again();
            pool.clear();
            assert_eq!(run(&prior), 3);
        }
        assert_eq!(run(&again()), 4);
        let patch = Arc::new(GameCatalog::default());
        assert_eq!(run(&pool.checkout(&patch, &req.profile, &token)), 5);
        req.profile.owned_pool.set_bank_quantity("new_material", 1);
        assert_eq!(run(&pool.checkout(&patch, &req.profile, &token)), 6);
    }
}
