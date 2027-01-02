//! Select the realtime implementation outside Voice and its transport contracts.
crate::app::voice::realtime::connect!(
    crate::app::voice::realtime,
    crate::bridge::openai::realtime
);

#[cfg(test)]
impl crate::app::voice::listeners::matrix::LocalPeer
    for crate::app::voice::listeners::matrix::Fixture
{
    async fn with_local_peer<F: Future>(task: F) -> F::Output {
        crate::bridge::matrix::voice::LOCAL_PEER.scope((), task).await
    }
}
