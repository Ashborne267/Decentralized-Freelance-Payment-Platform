//! Settlement history, stalled disputes and hostile token behaviour.

#![cfg(test)]

use crate::{
    EscrowContract, EscrowContractClient, EscrowError, EscrowStatus, Milestone, MilestoneSettled,
    STALLED_DISPUTE_GRACE_SECONDS,
};
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger},
    token::{Client as TokenClient, StellarAssetClient},
    Address, Env, Event as _, Vec,
};

struct Fx {
    env: Env,
    escrow: Address,
    client: Address,
    freelancer: Address,
    token: Address,
}

fn setup() -> Fx {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);
    let client = Address::generate(&env);
    let freelancer = Address::generate(&env);
    let token = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    StellarAssetClient::new(&env, &token).mint(&client, &10_000);
    let escrow = env.register(EscrowContract, ());
    EscrowContractClient::new(&env, &escrow)
        .init(&Address::generate(&env), &Address::generate(&env));
    Fx {
        env,
        escrow,
        client,
        freelancer,
        token,
    }
}

impl Fx {
    fn c(&self) -> EscrowContractClient<'_> {
        EscrowContractClient::new(&self.env, &self.escrow)
    }

    /// An unfunded two milestone escrow of 400 and 600 in `token`.
    fn created(&self, token: &Address) -> u64 {
        let mut milestones = Vec::new(&self.env);
        for amount in [400, 600] {
            milestones.push_back(Milestone {
                amount,
                released: false,
                released_amount: 0,
                deadline: 0,
            });
        }
        self.c()
            .create(&self.client, &self.freelancer, token, &milestones, &10_000)
    }

    fn funded(&self) -> u64 {
        let id = self.created(&self.token);
        self.c().fund(&id);
        id
    }
}

#[test]
fn resolve_reports_what_each_milestone_had_already_paid() {
    let f = setup();
    let id = f.funded();
    f.c().release_partial(&id, &0, &150);
    f.c().open_dispute(&id, &f.client);
    f.c().resolve(&id, &500, &350);

    let events = f.env.events().all();
    for (index, released_before, settled) in [(0, 150, 250), (1, 0, 600)] {
        let expected = MilestoneSettled {
            escrow_id: id,
            index,
            released_before,
            settled,
        }
        .to_xdr(&f.env, &f.escrow);
        assert!(events.events().contains(&expected));
    }
}

#[test]
fn freelancer_splits_a_stalled_dispute_once_after_the_grace_period() {
    let f = setup();
    let id = f.funded();
    f.c().open_dispute(&id, &f.client);
    let claimable_after = f.c().dispute_deadline(&id) + STALLED_DISPUTE_GRACE_SECONDS;

    f.env.ledger().set_timestamp(claimable_after);
    let res = f.c().try_claim_stalled_dispute(&id);
    assert!(matches!(
        res,
        Err(Ok(EscrowError::DisputeTimeoutNotReached))
    ));

    f.env.ledger().set_timestamp(claimable_after + 1);
    f.c().claim_stalled_dispute(&id);
    let token = TokenClient::new(&f.env, &f.token);
    assert_eq!(token.balance(&f.freelancer), 500);
    assert_eq!(token.balance(&f.client), 9_500);
    assert_eq!(token.balance(&f.escrow), 0);
    assert_eq!(f.c().get(&id).status, EscrowStatus::Completed);

    // Neither a late ruling nor the client reclaim can pay a second time.
    assert!(f.c().try_claim_stalled_dispute(&id).is_err());
    assert!(f.c().try_reclaim_after_dispute_timeout(&id).is_err());
    assert!(f.c().try_resolve(&id, &500, &500).is_err());
}
