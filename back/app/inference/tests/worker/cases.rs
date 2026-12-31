#[cfg(test)]
#[test]
fn background_waiters_leave_capacity_for_a_conversation() {
    let waiting = (0..MAX_BACKGROUND_INFERENCES)
        .map(|_| PendingInference {
            id: Uuid::new_v4(),
            interactive: false,
            nested:false,
        })
        .collect::<Vec<_>>();
    let background = PendingInference {
        id: Uuid::new_v4(),
        interactive: false,
        nested:false,
    };
    let conversation = PendingInference {
        id: Uuid::new_v4(),
        interactive: true,
        nested:false,
    };
    assert!(can_schedule(waiting[1..].iter().copied(), background));
    assert!(!can_schedule(waiting.iter().copied(), background));
    assert!(can_schedule(waiting.iter().copied(), conversation));
    assert!(!can_schedule(waiting.iter().copied(), waiting[0]));
    let child=PendingInference{id:Uuid::new_v4(),interactive:false,nested:true};
    let saturated=waiting.iter().copied().chain([conversation]);
    assert!(can_schedule(saturated.clone(),child));
    assert!(!can_schedule(saturated.clone(),PendingInference{id:Uuid::new_v4(),..conversation}));
    let children=(0..MAX_NESTED_INFERENCES).map(|_|PendingInference{id:Uuid::new_v4(),..child});
    assert!(!can_schedule(saturated.chain(children),child));
}
