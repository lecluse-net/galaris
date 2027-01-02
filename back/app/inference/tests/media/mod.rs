use super::*;

#[test]
fn durable_generation_requires_a_job_and_an_eligible_specialty() {
    let job = Uuid::new_v4();
    for kind in [Specialty::SoundGenerate, Specialty::MusicGenerate] {
        assert!(Generation::new(job, 1, None, kind).is_some());
        assert!(Generation::new(job, 1, Some(Uuid::new_v4()), kind).is_some());
        assert!(Generation::new(Uuid::nil(), 1, None, kind).is_none());
        assert!(Generation::new(job, 1, Some(Uuid::nil()), kind).is_none());
    }
    assert!(Generation::new(job, 1, None, Specialty::Transcription).is_none());
}
